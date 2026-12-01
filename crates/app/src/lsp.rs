//! On-demand language servers.
//!
//! Nothing here runs until an editor command asks for it. A server is spawned
//! lazily for the current language, documents are synchronised only when a
//! request is about to be sent, and diagnostics are ignored. This keeps an
//! idle editor free of background LSP processes and gutter noise.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Python,
    TypeScript,
    Rust,
}

impl Language {
    pub fn for_path(path: &Path) -> Option<Self> {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match extension.as_str() {
            "py" | "pyi" => Some(Self::Python),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::TypeScript),
            "rs" => Some(Self::Rust),
            _ => None,
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Python => "Python",
            Self::TypeScript => "TypeScript",
            Self::Rust => "Rust",
        }
    }

    fn language_id(self, path: &Path) -> &'static str {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match self {
            Self::Python => "python",
            Self::Rust => "rust",
            Self::TypeScript => match extension.as_str() {
                "tsx" => "typescriptreact",
                "jsx" => "javascriptreact",
                "js" | "mjs" | "cjs" => "javascript",
                _ => "typescript",
            },
        }
    }

    fn install_hint(self) -> &'static str {
        match self {
            Self::Python => {
                "Install pyright (npm i -g pyright) or pylsp (pip install python-lsp-server)"
            }
            Self::TypeScript => {
                "Install typescript-language-server (npm i -g typescript-language-server typescript)"
            }
            Self::Rust => "Install rust-analyzer (rustup component add rust-analyzer)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LspPosition {
    /// Zero-based line.
    pub line: u32,
    /// Zero-based UTF-16 code-unit column, as LSP defines it.
    pub character: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LspLocation {
    pub path: PathBuf,
    pub start: LspPosition,
    pub end: LspPosition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub detail: Option<String>,
    pub insert: String,
    /// Preferred replacement range from the server's `textEdit`.
    pub edit_range: Option<(LspPosition, LspPosition)>,
}

#[derive(Clone, Debug)]
pub enum LspResult {
    Locations(Vec<LspLocation>),
    Hover(Option<String>),
    Completions(Vec<CompletionItem>),
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestKind {
    Definition,
    References,
    Hover,
    Completion,
}

#[derive(Clone, Debug)]
pub struct RequestContext {
    pub path: PathBuf,
    /// Selection/caret at request time, in char offsets. Completion replaces it.
    pub range: (usize, usize),
    pub position: LspPosition,
}

pub enum LspEvent {
    Result {
        id: i64,
        kind: RequestKind,
        context: RequestContext,
        result: LspResult,
    },
    Error {
        id: Option<i64>,
        message: String,
    },
}

struct RawEvent {
    token: u64,
    value: Option<Value>,
}

struct Pending {
    token: u64,
    kind: RequestKind,
    context: RequestContext,
}

struct QueuedRequest {
    id: i64,
    kind: RequestKind,
    context: RequestContext,
    text: String,
}

enum ServerStatus {
    Starting,
    Ready,
}

struct Server {
    language: Language,
    token: u64,
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    root: PathBuf,
    status: ServerStatus,
    initialize_id: i64,
    open_docs: HashMap<PathBuf, i64>,
    queue: Vec<QueuedRequest>,
    last_used: Instant,
}

impl Drop for Server {
    fn drop(&mut self) {
        // A .cmd shim (npm-installed pyright/typescript-language-server) owns a
        // node child. Kill the tree so no orphan server survives the editor.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let pid = self.child.id().to_string();
            let mut kill = Command::new("taskkill");
            kill.args(["/PID", &pid, "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000);
            let _ = kill.spawn();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct LspManager {
    tx: Sender<RawEvent>,
    rx: Receiver<RawEvent>,
    next_id: i64,
    next_token: u64,
    servers: HashMap<Language, Server>,
    pending: HashMap<i64, Pending>,
}

impl Default for LspManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LspManager {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self {
            tx,
            rx,
            next_id: 1,
            next_token: 1,
            servers: HashMap::new(),
            pending: HashMap::new(),
        }
    }

    /// Queue or immediately send one request. The returned id identifies the
    /// matching [`LspEvent::Result`].
    #[allow(clippy::too_many_arguments)]
    pub fn request(
        &mut self,
        language: Language,
        root: &Path,
        path: &Path,
        text: &str,
        range: (usize, usize),
        position: LspPosition,
        kind: RequestKind,
    ) -> Result<i64, String> {
        self.ensure_server(language, root)?;
        let id = self.take_id();
        let context = RequestContext {
            path: path.to_path_buf(),
            range,
            position,
        };
        let server = self
            .servers
            .get(&language)
            .ok_or_else(|| "language server disappeared".to_string())?;
        let token = server.token;
        self.pending.insert(
            id,
            Pending {
                token,
                kind,
                context: context.clone(),
            },
        );

        let server = self
            .servers
            .get_mut(&language)
            .ok_or_else(|| "language server disappeared".to_string())?;
        server.last_used = Instant::now();
        if matches!(server.status, ServerStatus::Ready) {
            if let Err(error) = send_document(server, &context.path, text) {
                self.pending.remove(&id);
                return Err(error);
            }
            if let Err(error) = send_request(server, id, kind, &context) {
                self.pending.remove(&id);
                return Err(error);
            }
        } else {
            server.queue.push(QueuedRequest {
                id,
                kind,
                context,
                text: text.to_string(),
            });
        }
        Ok(id)
    }

    pub fn poll(&mut self) -> Vec<LspEvent> {
        let mut events = Vec::new();
        while let Ok(raw) = self.rx.try_recv() {
            let Some(language) = self.language_for_token(raw.token) else {
                continue;
            };
            let Some(value) = raw.value else {
                self.drop_server(language, raw.token, &mut events);
                continue;
            };

            let Some(id) = value.get("id").and_then(Value::as_i64) else {
                continue;
            };
            if value.get("method").is_some() {
                continue; // server request/notification handled by reader
            }
            let initialize_id = self
                .servers
                .get(&language)
                .map(|server| server.initialize_id);
            if initialize_id == Some(id) {
                self.finish_initialize(language, &value, &mut events);
                continue;
            }
            let Some(pending) = self.pending.remove(&id) else {
                continue;
            };
            let result = normalize_response(pending.kind, &value);
            events.push(LspEvent::Result {
                id,
                kind: pending.kind,
                context: pending.context,
                result,
            });
        }
        events
    }

    /// Stop servers that have been idle for a while. Starting a server is
    /// on-demand; leaving one alive forever would quietly undo that benefit.
    pub fn shutdown_idle(&mut self, idle: Duration) {
        if self.servers.is_empty() {
            return;
        }
        let pending_tokens: Vec<u64> = self.pending.values().map(|pending| pending.token).collect();
        let stale: Vec<Language> = self
            .servers
            .iter()
            .filter(|(_, server)| {
                matches!(server.status, ServerStatus::Ready)
                    && server.queue.is_empty()
                    && server.last_used.elapsed() >= idle
                    && !pending_tokens.contains(&server.token)
            })
            .map(|(language, _)| *language)
            .collect();
        for language in stale {
            self.servers.remove(&language);
        }
    }

    fn language_for_token(&self, token: u64) -> Option<Language> {
        self.servers
            .iter()
            .find_map(|(language, server)| (server.token == token).then_some(*language))
    }

    fn take_id(&mut self) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn ensure_server(&mut self, language: Language, root: &Path) -> Result<(), String> {
        if let Some(server) = self.servers.get(&language) {
            if server.root == root {
                return Ok(());
            }
        }
        if let Some(old) = self.servers.remove(&language) {
            let token = old.token;
            drop(old);
            self.drop_pending_for(
                token,
                "language server was restarted".to_string(),
                &mut Vec::new(),
            );
        }

        let Some(command) = find_server(language) else {
            return Err(format!(
                "No {} language server found. {}",
                language.display(),
                language.install_hint()
            ));
        };
        let token = self.next_token;
        self.next_token += 1;
        let mut process = Command::new(&command.program);
        process
            .args(&command.args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = process
            .spawn()
            .map_err(|error| format!("couldn't start {}: {error}", language.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "language server stdin unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "language server stdout unavailable".to_string())?;
        let stdin = Arc::new(Mutex::new(stdin));
        let root_uri = uri_for_path(root);
        let reader_root_uri = root_uri.clone();
        let reader_tx = self.tx.clone();
        let reader_stdin = Arc::clone(&stdin);
        thread::Builder::new()
            .name(format!("glyph-lsp-{}", language.display()))
            .spawn(move || reader_loop(stdout, reader_tx, token, reader_stdin, reader_root_uri))
            .map_err(|error| format!("couldn't start LSP reader: {error}"))?;

        let initialize_id = self.take_id();
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": initialize_id,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "clientInfo": { "name": "glyph", "version": env!("CARGO_PKG_VERSION") },
                "rootUri": root_uri,
                "workspaceFolders": [{ "uri": root_uri, "name": "glyph" }],
                "capabilities": {
                    "textDocument": {
                        "definition": { "linkSupport": true },
                        "references": {},
                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                        "completion": {
                            "completionItem": { "snippetSupport": false }
                        }
                    },
                    "workspace": { "workspaceFolders": true }
                },
                "trace": "off"
            }
        });
        if let Err(error) = write_message(&stdin, &initialize) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "couldn't initialize {}: {error}",
                language.display()
            ));
        }

        self.servers.insert(
            language,
            Server {
                language,
                token,
                child,
                stdin,
                root: root.to_path_buf(),
                status: ServerStatus::Starting,
                initialize_id,
                open_docs: HashMap::new(),
                queue: Vec::new(),
                last_used: Instant::now(),
            },
        );
        Ok(())
    }

    fn finish_initialize(&mut self, language: Language, value: &Value, events: &mut Vec<LspEvent>) {
        if let Some(error) = value.get("error").map(error_text) {
            self.fail_server(language, error, events);
            return;
        }
        let Some(server) = self.servers.get_mut(&language) else {
            return;
        };
        if write_message(
            &server.stdin,
            &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
        )
        .is_err()
        {
            self.fail_server(
                language,
                format!("{} exited during initialization", language.display()),
                events,
            );
            return;
        }
        server.status = ServerStatus::Ready;
        let queued = std::mem::take(&mut server.queue);
        for request in queued {
            let result = send_document(server, &request.context.path, &request.text)
                .and_then(|()| send_request(server, request.id, request.kind, &request.context));
            if let Err(error) = result {
                self.pending.remove(&request.id);
                events.push(LspEvent::Error {
                    id: Some(request.id),
                    message: error,
                });
            }
        }
    }

    fn fail_server(&mut self, language: Language, message: String, events: &mut Vec<LspEvent>) {
        let token = self.servers.get(&language).map(|server| server.token);
        self.servers.remove(&language);
        if let Some(token) = token {
            self.drop_pending_for(token, message, events);
        }
    }

    fn drop_server(&mut self, language: Language, token: u64, events: &mut Vec<LspEvent>) {
        if self
            .servers
            .get(&language)
            .is_some_and(|server| server.token == token)
        {
            self.servers.remove(&language);
            self.drop_pending_for(token, "language server exited".to_string(), events);
        }
    }

    fn drop_pending_for(&mut self, token: u64, message: String, events: &mut Vec<LspEvent>) {
        let ids: Vec<i64> = self
            .pending
            .iter()
            .filter_map(|(id, pending)| (pending.token == token).then_some(*id))
            .collect();
        for id in ids {
            self.pending.remove(&id);
            events.push(LspEvent::Error {
                id: Some(id),
                message: message.clone(),
            });
        }
    }
}

fn reader_loop(
    stdout: std::process::ChildStdout,
    tx: Sender<RawEvent>,
    token: u64,
    stdin: Arc<Mutex<ChildStdin>>,
    root_uri: String,
) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_message(&mut reader) {
            Ok(value) => {
                if value.get("method").is_some() && value.get("id").is_some() {
                    answer_server_request(&value, &stdin, &root_uri);
                    continue;
                }
                if tx
                    .send(RawEvent {
                        token,
                        value: Some(value),
                    })
                    .is_err()
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let _ = tx.send(RawEvent { token, value: None });
}

fn answer_server_request(value: &Value, stdin: &Arc<Mutex<ChildStdin>>, root_uri: &str) {
    let Some(id) = value.get("id") else {
        return;
    };
    let method = value.get("method").and_then(Value::as_str).unwrap_or("");
    let result = match method {
        "workspace/configuration" => {
            let count = value
                .pointer("/params/items")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            Value::Array(vec![Value::Null; count])
        }
        "workspace/workspaceFolders" => json!([{ "uri": root_uri, "name": "glyph" }]),
        _ => Value::Null,
    };
    let _ = write_message(
        stdin,
        &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
    );
}

fn send_document(server: &mut Server, path: &Path, text: &str) -> Result<(), String> {
    let uri = uri_for_path(path);
    let language_id = server.language.language_id(path);
    if let Some(version) = server.open_docs.get_mut(path) {
        *version += 1;
        let message = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": uri, "version": *version },
                "contentChanges": [{ "text": text }]
            }
        });
        write_message(&server.stdin, &message).map_err(|error| error.to_string())
    } else {
        server.open_docs.insert(path.to_path_buf(), 1);
        let message = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": 1,
                    "text": text
                }
            }
        });
        write_message(&server.stdin, &message).map_err(|error| error.to_string())
    }
}

fn send_request(
    server: &Server,
    id: i64,
    kind: RequestKind,
    context: &RequestContext,
) -> Result<(), String> {
    let uri = uri_for_path(&context.path);
    let position = json!({
        "line": context.position.line,
        "character": context.position.character
    });
    let (method, params) = match kind {
        RequestKind::Definition => (
            "textDocument/definition",
            json!({ "textDocument": { "uri": uri }, "position": position }),
        ),
        RequestKind::References => (
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri },
                "position": position,
                "context": { "includeDeclaration": true }
            }),
        ),
        RequestKind::Hover => (
            "textDocument/hover",
            json!({ "textDocument": { "uri": uri }, "position": position }),
        ),
        RequestKind::Completion => (
            "textDocument/completion",
            json!({
                "textDocument": { "uri": uri },
                "position": position,
                "context": { "triggerKind": 1 }
            }),
        ),
    };
    write_message(
        &server.stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }),
    )
    .map_err(|error| error.to_string())
}

fn read_message(reader: &mut impl BufRead) -> std::io::Result<Value> {
    let mut content_length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "LSP stream closed",
            ));
        }
        let header = line.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some(value) = header.strip_prefix("Content-Length:") {
            content_length = value.trim().parse::<usize>().ok();
        }
    }
    let length = content_length.ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "missing Content-Length")
    })?;
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

fn write_message(stdin: &Arc<Mutex<ChildStdin>>, value: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(value)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let mut stdin = stdin
        .lock()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "LSP stdin poisoned"))?;
    write!(stdin, "Content-Length: {}\r\n\r\n", body.len())?;
    stdin.write_all(&body)?;
    stdin.flush()
}

fn normalize_response(kind: RequestKind, value: &Value) -> LspResult {
    if let Some(error) = value.get("error").map(error_text) {
        return LspResult::Error(error);
    }
    let result = value.get("result").unwrap_or(&Value::Null);
    match kind {
        RequestKind::Definition | RequestKind::References => {
            LspResult::Locations(normalize_locations(result))
        }
        RequestKind::Hover => LspResult::Hover(normalize_hover(result)),
        RequestKind::Completion => LspResult::Completions(normalize_completions(result)),
    }
}

fn normalize_locations(value: &Value) -> Vec<LspLocation> {
    let entries: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![value],
        _ => Vec::new(),
    };
    let mut locations = Vec::new();
    for entry in entries {
        let uri = entry
            .get("targetUri")
            .or_else(|| entry.get("uri"))
            .and_then(Value::as_str);
        let Some(uri) = uri else {
            continue;
        };
        let Some(path) = path_for_uri(uri) else {
            continue;
        };
        let range = entry
            .get("targetSelectionRange")
            .or_else(|| entry.get("targetRange"))
            .or_else(|| entry.get("range"));
        let Some(range) = range else {
            continue;
        };
        let Some(start) = range_position(range, "start") else {
            continue;
        };
        let end = range_position(range, "end").unwrap_or(start);
        locations.push(LspLocation { path, start, end });
    }
    locations.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then(a.start.line.cmp(&b.start.line))
            .then(a.start.character.cmp(&b.start.character))
    });
    locations.dedup();
    locations
}

fn range_position(range: &Value, key: &str) -> Option<LspPosition> {
    let position = range.get(key)?;
    Some(LspPosition {
        line: position.get("line")?.as_u64()? as u32,
        character: position.get("character")?.as_u64()? as u32,
    })
}

fn normalize_hover(value: &Value) -> Option<String> {
    let contents = value.get("contents")?;
    let text = clean_hover_markdown(&hover_contents(contents));
    if text.is_empty() {
        None
    } else {
        Some(text.chars().take(12_000).collect())
    }
}

/// Hover bodies are usually Markdown. The overlay is deliberately plain text,
/// so strip fence lines and inline backticks while leaving code intact.
fn clean_hover_markdown(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            continue;
        }
        cleaned.push_str(&line.replace('`', ""));
        cleaned.push('\n');
    }
    cleaned.trim().to_string()
}

fn hover_contents(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(hover_contents)
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(object) => {
            if let Some(value) = object.get("value").and_then(Value::as_str) {
                value.to_string()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

fn normalize_completions(value: &Value) -> Vec<CompletionItem> {
    let items = value
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| value.as_array());
    let Some(items) = items else {
        return Vec::new();
    };
    items
        .iter()
        .take(500)
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_string();
            let detail = item
                .get("detail")
                .and_then(Value::as_str)
                .filter(|detail| !detail.is_empty())
                .map(str::to_string);
            let text_edit = item.get("textEdit");
            let insert = text_edit
                .and_then(|edit| edit.get("newText"))
                .or_else(|| item.get("insertText"))
                .and_then(Value::as_str)
                .unwrap_or(&label)
                .to_string();
            let edit_range = text_edit.and_then(|edit| {
                edit.get("range")
                    .or_else(|| edit.get("replace"))
                    .and_then(|range| {
                        Some((
                            range_position(range, "start")?,
                            range_position(range, "end")?,
                        ))
                    })
            });
            Some(CompletionItem {
                label,
                detail,
                insert,
                edit_range,
            })
        })
        .collect()
}

fn error_text(error: &Value) -> String {
    error
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "language server error".to_string())
}

/// Convert a char offset in the buffer to the UTF-16 line/column LSP expects.
pub fn position_for(buffer: &glyph_core::buffer::Buffer, char_idx: usize) -> LspPosition {
    let (line, column) = buffer.line_col(char_idx);
    let utf16 = buffer
        .line(line)
        .chars()
        .take(column)
        .map(|ch| ch.len_utf16() as u32)
        .sum();
    LspPosition {
        line: line as u32,
        character: utf16,
    }
}

/// Convert an LSP position back to a char offset, clamping stale positions.
pub fn char_for(buffer: &glyph_core::buffer::Buffer, position: LspPosition) -> usize {
    let line = (position.line as usize).min(buffer.line_count().saturating_sub(1));
    let text = buffer.line(line);
    let mut utf16 = 0u32;
    let mut column = 0usize;
    for ch in text.chars() {
        if utf16 >= position.character {
            break;
        }
        utf16 += ch.len_utf16() as u32;
        column += 1;
    }
    buffer.char_of(line, column)
}

pub fn uri_for_path(path: &Path) -> String {
    let cleaned = clean_path(path);
    url::Url::from_file_path(&cleaned)
        .map(|url| url.to_string())
        .unwrap_or_else(|_| format!("file:///{}", cleaned.to_string_lossy().replace('\\', "/")))
}

pub fn path_for_uri(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri).ok()?.to_file_path().ok()
}

fn clean_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

struct ServerCommand {
    program: OsString,
    args: Vec<OsString>,
}

fn find_server(language: Language) -> Option<ServerCommand> {
    for (name, args) in language_candidates(language) {
        if let Some(path) = find_in_path(name) {
            return Some(command_for(&path, args));
        }
    }
    None
}

fn language_candidates(language: Language) -> &'static [(&'static str, &'static [&'static str])] {
    const STDIO: &[&str] = &["--stdio"];
    const NONE: &[&str] = &[];
    match language {
        Language::Python => &[
            ("pyright-langserver", STDIO),
            ("basedpyright-langserver", STDIO),
            ("pylsp", NONE),
        ],
        Language::TypeScript => &[("typescript-language-server", STDIO)],
        Language::Rust => &[("rust-analyzer", NONE)],
    }
}

fn command_for(path: &Path, args: &[&str]) -> ServerCommand {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut command_args = Vec::new();
    let program = if matches!(extension.as_str(), "cmd" | "bat") {
        command_args.push(OsString::from("/C"));
        command_args.push(path.as_os_str().to_os_string());
        OsString::from("cmd")
    } else {
        path.as_os_str().to_os_string()
    };
    command_args.extend(args.iter().map(OsString::from));
    ServerCommand {
        program,
        args: command_args,
    }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let direct = directory.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        #[cfg(windows)]
        {
            for extension in ["exe", "cmd", "bat"] {
                let candidate = directory.join(format!("{name}.{extension}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_length_frames_round_trip() {
        let body = br#"{"jsonrpc":"2.0","id":1,"result":null}"#;
        let frame = format!("Content-Length: {}\r\n\r\n", body.len());
        let mut bytes = frame.into_bytes();
        bytes.extend_from_slice(body);
        let mut reader = BufReader::new(std::io::Cursor::new(bytes));
        let value = read_message(&mut reader).expect("frame");
        assert_eq!(value["id"], 1);
    }

    #[test]
    fn definition_link_becomes_a_location() {
        let value = json!({
            "result": [{
                "targetUri": "file:///C:/work/main.py",
                "targetRange": {
                    "start": { "line": 4, "character": 2 },
                    "end": { "line": 4, "character": 9 }
                },
                "targetSelectionRange": {
                    "start": { "line": 4, "character": 4 },
                    "end": { "line": 4, "character": 8 }
                }
            }]
        });
        match normalize_response(RequestKind::Definition, &value) {
            LspResult::Locations(locations) => {
                assert_eq!(locations.len(), 1);
                // A Windows URI only turns into a Windows path on Windows; on
                // Unix the whole string stays one filename component.
                #[cfg(windows)]
                assert_eq!(locations[0].path, PathBuf::from(r"C:\work\main.py"));
                assert_eq!(locations[0].start.line, 4);
                assert_eq!(locations[0].start.character, 4);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn hover_markup_is_plain_text() {
        let value = json!({
            "result": {
                "contents": { "kind": "markdown", "value": "```python\ndef greet()\n```" }
            }
        });
        match normalize_response(RequestKind::Hover, &value) {
            LspResult::Hover(Some(text)) => assert!(text.contains("def greet")),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn completion_list_prefers_text_edit() {
        let value = json!({
            "result": {
                "isIncomplete": false,
                "items": [{
                    "label": "greet",
                    "detail": "function",
                    "textEdit": {
                        "newText": "greet",
                        "range": {
                            "start": { "line": 2, "character": 4 },
                            "end": { "line": 2, "character": 7 }
                        }
                    }
                }]
            }
        });
        match normalize_response(RequestKind::Completion, &value) {
            LspResult::Completions(items) => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].insert, "greet");
                assert_eq!(
                    items[0].edit_range,
                    Some((
                        LspPosition {
                            line: 2,
                            character: 4
                        },
                        LspPosition {
                            line: 2,
                            character: 7
                        }
                    ))
                );
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn positions_use_utf16_code_units() {
        let buffer = glyph_core::buffer::Buffer::from_text("a😀b\n");
        let after_emoji = 2;
        let position = position_for(&buffer, after_emoji);
        assert_eq!(position.line, 0);
        assert_eq!(position.character, 3);
        assert_eq!(char_for(&buffer, position), after_emoji);
    }

    #[test]
    #[ignore = "requires pylsp or pyright on PATH"]
    fn real_python_definition_and_hover() {
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.py");
        let text = "def greet(name):\n    return f\"hello {name}\"\n\nprint(greet(\"world\"))\n";
        std::fs::write(&path, text).unwrap();
        let buffer = glyph_core::buffer::Buffer::from_text(text);
        let call = text.find("greet(\"world\")").unwrap() + 1;
        let position = position_for(&buffer, call);
        let mut manager = LspManager::new();
        let id = manager
            .request(
                Language::Python,
                dir.path(),
                &path,
                text,
                (call, call),
                position,
                RequestKind::Definition,
            )
            .expect("request definition");
        let definition = wait_for_result(&mut manager, id, Duration::from_secs(20))
            .expect("definition response");
        match definition {
            LspResult::Locations(locations) => assert!(!locations.is_empty()),
            other => panic!("unexpected definition: {other:?}"),
        }

        let id = manager
            .request(
                Language::Python,
                dir.path(),
                &path,
                text,
                (call, call),
                position,
                RequestKind::References,
            )
            .expect("request references");
        let references = wait_for_result(&mut manager, id, Duration::from_secs(20))
            .expect("references response");
        match references {
            LspResult::Locations(locations) => assert!(locations.len() >= 2),
            other => panic!("unexpected references: {other:?}"),
        }

        let id = manager
            .request(
                Language::Python,
                dir.path(),
                &path,
                text,
                (call, call),
                position,
                RequestKind::Hover,
            )
            .expect("request hover");
        let hover =
            wait_for_result(&mut manager, id, Duration::from_secs(20)).expect("hover response");
        match hover {
            LspResult::Hover(Some(text)) => assert!(text.to_lowercase().contains("greet")),
            other => panic!("unexpected hover: {other:?}"),
        }

        let completion_path = dir.path().join("complete.py");
        let completion_text = "pri\n";
        std::fs::write(&completion_path, completion_text).unwrap();
        let buffer = glyph_core::buffer::Buffer::from_text(completion_text);
        let position = position_for(&buffer, 3);
        let id = manager
            .request(
                Language::Python,
                dir.path(),
                &completion_path,
                completion_text,
                (3, 3),
                position,
                RequestKind::Completion,
            )
            .expect("request completion");
        let completion = wait_for_result(&mut manager, id, Duration::from_secs(20))
            .expect("completion response");
        match completion {
            LspResult::Completions(items) => {
                let print = items
                    .iter()
                    .find(|item| item.insert.starts_with("print"))
                    .expect("print completion");
                assert_eq!(print.insert, "print");
            }
            other => panic!("unexpected completion: {other:?}"),
        }
    }

    fn wait_for_result(
        manager: &mut LspManager,
        id: i64,
        timeout: std::time::Duration,
    ) -> Option<LspResult> {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            for event in manager.poll() {
                if let LspEvent::Result {
                    id: event_id,
                    result,
                    ..
                } = event
                {
                    if event_id == id {
                        return Some(result);
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        None
    }

    #[test]
    fn verbatim_windows_paths_become_file_uris() {
        let uri = uri_for_path(Path::new(r"\\?\C:\work\main.py"));
        assert_eq!(uri, "file:///C:/work/main.py");
        // Turning the URI back into a PathBuf only means anything on Windows:
        // on Unix the whole "C:\work\main.py" string is a single filename.
        #[cfg(windows)]
        assert_eq!(
            path_for_uri(&uri).unwrap(),
            PathBuf::from(r"C:\work\main.py")
        );
    }
}
