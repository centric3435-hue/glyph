//! Runs an on-demand check for the current file.
#![cfg_attr(test, allow(dead_code))]
//!
//! Tree-sitter syntax runs in-process. An external checker (ruff, pyright,
//! javac, cargo) is auto-detected and run in the background with a timeout —
//! nothing here ever touches the UI thread.

use glyph_core::diagnostics::{
    parse_cargo_json, parse_generic, parse_pyright_json, parse_ruff_json, syntax_diagnostics,
    Diagnostic,
};
use glyph_core::highlight::Lang;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

pub struct CheckRequest {
    pub path: PathBuf,
    pub text: String,
    pub lang: Option<Lang>,
    pub workspace_root: Option<PathBuf>,
    pub custom: Option<Vec<String>>,
    pub seq: u64,
}

pub struct CheckOutcome {
    pub seq: u64,
    pub diagnostics: Vec<Diagnostic>,
    pub tool: Option<String>,
    pub note: Option<String>,
}

pub struct CheckWorker {
    tx: Sender<CheckRequest>,
    rx: Receiver<CheckOutcome>,
    pub busy: bool,
}

impl Default for CheckWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl CheckWorker {
    pub fn new() -> Self {
        let (tx, work_rx) = channel::<CheckRequest>();
        let (done_tx, rx) = channel();

        std::thread::Builder::new()
            .name("glyph-check".into())
            .spawn(move || {
                while let Ok(request) = work_rx.recv() {
                    // A new request supersedes a queued one.
                    let mut latest = request;
                    while let Ok(newer) = work_rx.try_recv() {
                        latest = newer;
                    }
                    let outcome = run_check(latest);
                    if done_tx.send(outcome).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn check thread");

        Self {
            tx,
            rx,
            busy: false,
        }
    }

    pub fn check(&mut self, request: CheckRequest) {
        self.busy = true;
        let _ = self.tx.send(request);
    }

    pub fn poll(&mut self) -> Option<CheckOutcome> {
        let outcome = self.rx.try_recv().ok()?;
        self.busy = false;
        Some(outcome)
    }
}

fn run_check(request: CheckRequest) -> CheckOutcome {
    let syntax = request
        .lang
        .map(|lang| syntax_diagnostics(lang, &request.text))
        .unwrap_or_default();

    let external = external_check(&request);

    let mut diagnostics = syntax;
    let (tool, note) = if let Some(mut external) = external {
        let tool = external.tool.take();
        let note = external.note.take();
        if !external.diagnostics.is_empty() {
            // A compiler/linter that already reports a line makes the
            // tree-sitter duplicate for that line noise.
            let reported: std::collections::HashSet<usize> = external
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.line)
                .collect();
            diagnostics.retain(|diagnostic| !reported.contains(&diagnostic.line));
        }
        diagnostics.append(&mut external.diagnostics);
        (tool, note)
    } else {
        (None, None)
    };
    diagnostics.sort_by(|a, b| {
        (a.line, a.column, a.message.as_str()).cmp(&(b.line, b.column, b.message.as_str()))
    });
    diagnostics.dedup_by(|a, b| a.line == b.line && a.column == b.column && a.message == b.message);
    diagnostics.truncate(100);

    CheckOutcome {
        seq: request.seq,
        diagnostics,
        tool,
        note,
    }
}

struct External {
    diagnostics: Vec<Diagnostic>,
    tool: Option<String>,
    note: Option<String>,
}

#[cfg(test)]
fn external_check(_request: &CheckRequest) -> Option<External> {
    None
}

#[cfg(not(test))]
fn external_check(request: &CheckRequest) -> Option<External> {
    let extension = request
        .path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if let Some(custom) = &request.custom {
        if !custom.is_empty() {
            return Some(run_custom(custom, request));
        }
    }

    match extension.as_str() {
        "py" | "pyi" => Some(python_check(request)),
        "java" => Some(java_check(request)),
        "rs" => Some(rust_check(request)),
        _ => Some(External {
            diagnostics: Vec::new(),
            tool: None,
            note: Some("No external checker for this file type".into()),
        }),
    }
}

fn run_custom(custom: &[String], request: &CheckRequest) -> External {
    let program = &custom[0];
    let mut replaced = false;
    let mut args: Vec<String> = custom[1..]
        .iter()
        .map(|arg| {
            if arg.contains("{file}") {
                replaced = true;
                arg.replace("{file}", &request.path.to_string_lossy())
            } else {
                arg.clone()
            }
        })
        .collect();
    if !replaced {
        args.push(request.path.to_string_lossy().into_owned());
    }
    let cwd = request.workspace_root.as_deref();
    match run(program, &args, cwd, Duration::from_secs(60)) {
        Ok(output) => parse_external_output(&output.combined(), &request.path, "custom"),
        Err(error) => External {
            diagnostics: Vec::new(),
            tool: Some("custom".into()),
            note: Some(format!("checker failed: {error}")),
        },
    }
}

fn python_check(request: &CheckRequest) -> External {
    let venv = find_venv(&request.path, request.workspace_root.as_deref());
    let cwd = request.workspace_root.as_deref();

    // 1. ruff (fast, catches undefined names) — prefer the venv copy.
    let mut ruff_candidates: Vec<PathBuf> = Vec::new();
    if let Some(venv) = &venv {
        ruff_candidates.push(venv.join("Scripts/ruff.exe"));
        ruff_candidates.push(venv.join("bin/ruff"));
    }
    ruff_candidates.push(PathBuf::from("ruff"));
    for ruff in ruff_candidates {
        if !is_executable(&ruff) {
            continue;
        }
        let file = request.path.to_string_lossy().into_owned();
        let args = vec![
            "check".to_string(),
            "--output-format=json".to_string(),
            "--no-cache".to_string(),
            file,
        ];
        if let Ok(output) = run(&path_string(&ruff), &args, cwd, Duration::from_secs(30)) {
            if let Some(diagnostics) = parse_ruff_json(&output.stdout, &request.path) {
                return External {
                    diagnostics,
                    tool: Some("ruff".into()),
                    note: None,
                };
            }
        }
    }

    // 2. pyright (types)
    if command_available_pyright() {
        let file = request.path.to_string_lossy().into_owned();
        let output = if cfg!(windows) {
            run(
                "cmd",
                &["/C".into(), "pyright".into(), "--outputjson".into(), file],
                cwd,
                Duration::from_secs(60),
            )
        } else {
            run(
                "pyright",
                &["--outputjson".into(), file],
                cwd,
                Duration::from_secs(60),
            )
        };
        if let Ok(output) = output {
            if let Some(diagnostics) = parse_pyright_json(&output.stdout, &request.path) {
                return External {
                    diagnostics,
                    tool: Some("pyright".into()),
                    note: None,
                };
            }
        }
    }

    // 3. Python itself: syntax only, without writing __pycache__.
    let python = venv_python(&venv).unwrap_or_else(|| PathBuf::from("python"));
    if is_executable(&python) {
        const SCRIPT: &str = "import sys\np=sys.argv[1]\ntry:\n compile(open(p,encoding='utf-8').read(),p,'exec')\nexcept SyntaxError as e:\n print(f'{p}:{e.lineno or 1}:{e.offset or 1}: error: {e.msg}')";
        let args = vec![
            "-c".to_string(),
            SCRIPT.to_string(),
            request.path.to_string_lossy().into_owned(),
        ];
        if let Ok(output) = run(&path_string(&python), &args, cwd, Duration::from_secs(20)) {
            let diagnostics = parse_generic(&output.combined(), &request.path);
            return External {
                diagnostics,
                tool: Some("python (syntax)".into()),
                note: Some("install ruff or pyright for semantic checks".into()),
            };
        }
    }

    External {
        diagnostics: Vec::new(),
        tool: None,
        note: Some("No Python checker found — syntax only".into()),
    }
}

fn java_check(request: &CheckRequest) -> External {
    if !is_executable(Path::new("javac")) {
        return External {
            diagnostics: Vec::new(),
            tool: None,
            note: Some("javac not found — syntax only".into()),
        };
    }
    let temp = std::env::temp_dir().join(format!(
        "glyph-javac-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    if std::fs::create_dir_all(&temp).is_err() {
        return External {
            diagnostics: Vec::new(),
            tool: Some("javac".into()),
            note: Some("couldn't create a temp output folder".into()),
        };
    }
    let args = vec![
        "-Xlint:all".to_string(),
        "-proc:none".to_string(),
        "-d".to_string(),
        temp.to_string_lossy().into_owned(),
        request.path.to_string_lossy().into_owned(),
    ];
    let cwd = request.workspace_root.as_deref();
    let output = run("javac", &args, cwd, Duration::from_secs(60));
    let _ = std::fs::remove_dir_all(&temp);
    match output {
        Ok(output) => External {
            diagnostics: parse_generic(&output.combined(), &request.path),
            tool: Some("javac".into()),
            note: None,
        },
        Err(error) => External {
            diagnostics: Vec::new(),
            tool: Some("javac".into()),
            note: Some(format!("javac failed: {error}")),
        },
    }
}

fn rust_check(request: &CheckRequest) -> External {
    let Some(root) = cargo_root(&request.path) else {
        return External {
            diagnostics: Vec::new(),
            tool: None,
            note: Some("No Cargo.toml found — syntax only".into()),
        };
    };
    if !is_executable(Path::new("cargo")) {
        return External {
            diagnostics: Vec::new(),
            tool: None,
            note: Some("cargo not found — syntax only".into()),
        };
    }
    let args = vec![
        "check".to_string(),
        "--message-format=json".to_string(),
        "--quiet".to_string(),
    ];
    match run("cargo", &args, Some(&root), Duration::from_secs(120)) {
        Ok(output) => External {
            diagnostics: parse_cargo_json(&output.combined(), &root, &request.path),
            tool: Some("cargo".into()),
            note: None,
        },
        Err(error) => External {
            diagnostics: Vec::new(),
            tool: Some("cargo".into()),
            note: Some(format!("cargo check failed: {error}")),
        },
    }
}

fn parse_external_output(output: &str, file: &Path, tool: &str) -> External {
    if let Some(diagnostics) = parse_ruff_json(output, file) {
        return External {
            diagnostics,
            tool: Some(tool.into()),
            note: None,
        };
    }
    if let Some(diagnostics) = parse_pyright_json(output, file) {
        return External {
            diagnostics,
            tool: Some(tool.into()),
            note: None,
        };
    }
    External {
        diagnostics: parse_generic(output, file),
        tool: Some(tool.into()),
        note: None,
    }
}

#[allow(dead_code)]
struct ProcessOutput {
    stdout: String,
    stderr: String,
    success: bool,
}

#[allow(dead_code)]
impl ProcessOutput {
    fn combined(&self) -> String {
        let mut text = String::with_capacity(self.stdout.len() + self.stderr.len() + 1);
        text.push_str(&self.stderr);
        text.push('\n');
        text.push_str(&self.stdout);
        text
    }
}

#[allow(dead_code)]
fn run(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    timeout: Duration,
) -> io::Result<ProcessOutput> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = command.spawn()?;
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            let output = child.wait_with_output()?;
            return Ok(ProcessOutput {
                stdout: limited(&output.stdout),
                stderr: limited(&output.stderr),
                success: output.status.success(),
            });
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, "checker timed out"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[allow(dead_code)]
fn limited(bytes: &[u8]) -> String {
    const MAX: usize = 1_000_000;
    let bytes = if bytes.len() > MAX {
        &bytes[..MAX]
    } else {
        bytes
    };
    String::from_utf8_lossy(bytes).into_owned()
}

#[allow(dead_code)]
fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn is_executable(path: &Path) -> bool {
    if path.is_absolute() {
        return path.is_file();
    }
    run(
        &path.to_string_lossy(),
        &["--version".to_string()],
        None,
        Duration::from_secs(5),
    )
    .map(|output| output.success)
    .unwrap_or(false)
}

fn command_available_pyright() -> bool {
    let output = if cfg!(windows) {
        run(
            "cmd",
            &[
                "/C".to_string(),
                "pyright".to_string(),
                "--version".to_string(),
            ],
            None,
            Duration::from_secs(5),
        )
    } else {
        run(
            "pyright",
            &["--version".to_string()],
            None,
            Duration::from_secs(5),
        )
    };
    output.map(|output| output.success).unwrap_or(false)
}

fn find_venv(file: &Path, workspace: Option<&Path>) -> Option<PathBuf> {
    let mut dir = file.parent();
    while let Some(current) = dir {
        for name in [".venv", "venv", "env"] {
            let candidate = current.join(name);
            if candidate.join("Scripts/python.exe").is_file()
                || candidate.join("bin/python").is_file()
            {
                return Some(candidate);
            }
        }
        if workspace.is_some_and(|workspace| current == workspace) {
            break;
        }
        dir = current.parent();
    }
    None
}

fn venv_python(venv: &Option<PathBuf>) -> Option<PathBuf> {
    let venv = venv.as_ref()?;
    for candidate in [venv.join("Scripts/python.exe"), venv.join("bin/python")] {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn cargo_root(file: &Path) -> Option<PathBuf> {
    let mut dir = file.parent();
    while let Some(current) = dir {
        if current.join("Cargo.toml").is_file() {
            return Some(current.to_path_buf());
        }
        dir = current.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires ruff on PATH"]
    fn ruff_reports_an_undefined_name() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("app.py");
        std::fs::write(&file, "def f():\n    return total\n").unwrap();
        let request = CheckRequest {
            path: file,
            text: String::new(),
            lang: Some(Lang::Python),
            workspace_root: Some(temp.path().to_path_buf()),
            custom: None,
            seq: 1,
        };
        let external = python_check(&request);
        assert_eq!(external.tool.as_deref(), Some("ruff"));
        assert!(
            external
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("Undefined name")),
            "{:?}",
            external.diagnostics
        );
    }

    #[test]
    fn run_captures_process_output() {
        let (program, args): (&str, Vec<String>) = if cfg!(windows) {
            (
                "cmd",
                vec!["/C".to_string(), "echo hello-glyph".to_string()],
            )
        } else {
            ("sh", vec!["-c".to_string(), "echo hello-glyph".to_string()])
        };
        let output = run(program, &args, None, Duration::from_secs(5)).expect("spawn");
        assert!(output.stdout.contains("hello-glyph"));
        assert!(output.success);
    }

    #[test]
    fn syntax_only_outcome_is_reported() {
        let request = CheckRequest {
            path: PathBuf::from(r"C:\work\app.py"),
            text: "def f(:\n".to_string(),
            lang: Some(Lang::Python),
            workspace_root: None,
            custom: None,
            seq: 7,
        };
        let outcome = run_check(request);
        assert_eq!(outcome.seq, 7);
        assert!(!outcome.diagnostics.is_empty());
        assert!(outcome
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.source == "syntax"));
    }
}
