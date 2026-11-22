//! The app: one text surface + a whisper-thin status strip. Nothing else.

use crate::editor::{self, EditorState};
use crate::highlight_worker::HighlightHandle;
use crate::theme::Theme;
use crate::workspace_worker::WorkspaceWorker;
use eframe::egui::{self, Color32, Frame, Key, Margin, Stroke, TextEdit};
use hush_core::buffer::Buffer;
use hush_core::fs;
use hush_core::highlight::lang_for_path;
#[cfg(test)]
use hush_core::highlight::{Span, Style};
use hush_core::workspace::{FileMatch, RecentEntry, WorkspaceIndex};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HIGHLIGHT_DEBOUNCE: Duration = Duration::from_millis(150);
const RECENT_LIMIT: usize = 200;
const SWITCHER_LIMIT: usize = 12;

#[derive(Default)]
struct SwitcherState {
    open: bool,
    query: String,
    selected: usize,
    focus_query: bool,
}

pub struct Hush {
    theme: Theme,
    buffer: Buffer,
    editor: EditorState,
    highlight: HighlightHandle,
    last_edit: Option<Instant>,
    workspace_worker: WorkspaceWorker,
    workspace: Option<WorkspaceIndex>,
    workspace_root: Option<PathBuf>,
    workspace_error: Option<String>,
    recent: Vec<RecentEntry>,
    switcher: SwitcherState,
    error: Option<String>,
}

impl Hush {
    pub fn new(cc: &eframe::CreationContext<'_>, path: Option<PathBuf>) -> Self {
        let theme = Theme::default();
        theme.install(&cc.egui_ctx);

        let initial_path = path.clone();
        let mut error = None;
        let buffer = match path {
            Some(p) => Buffer::open(&p).unwrap_or_else(|e| {
                error = Some(format!("couldn't open {}: {e}", p.display()));
                Buffer::from_text("")
            }),
            None => Buffer::from_text(""),
        };

        let mut app = Self {
            theme,
            buffer,
            editor: EditorState::default(),
            highlight: HighlightHandle::new(),
            last_edit: None,
            workspace_worker: WorkspaceWorker::new(),
            workspace: None,
            workspace_root: None,
            workspace_error: None,
            recent: load_recent(),
            switcher: SwitcherState::default(),
            error,
        };
        app.request_highlight(true);
        if let Some(path) = initial_path {
            app.record_open(&path);
        }
        app
    }

    fn file_label(&self) -> String {
        self.buffer
            .path()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".to_string())
    }

    fn request_highlight(&mut self, immediate: bool) {
        let lang = self.buffer.path().and_then(lang_for_path);
        if lang.is_none() && !immediate {
            return;
        }
        if lang.is_none() {
            self.highlight.spans = None;
            return;
        }
        self.highlight.request(lang, self.buffer.text());
        let _ = immediate;
    }

    fn open_file(&mut self, path: PathBuf) {
        if self.buffer.dirty() {
            if self.buffer.path() == Some(path.as_path()) {
                return;
            }
            self.error = Some("Unsaved changes — save with Ctrl+S before switching files".into());
            return;
        }
        match Buffer::open(&path) {
            Ok(buffer) => {
                self.buffer = buffer;
                self.editor = EditorState::default();
                self.highlight.spans = None;
                self.last_edit = None;
                self.error = None;
                self.request_highlight(true);
                self.record_open(&path);
            }
            Err(e) => self.error = Some(format!("couldn't open {}: {e}", path.display())),
        }
    }

    fn pick_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_file() {
            self.open_file(path);
        }
    }

    fn pick_workspace(&mut self) {
        if self.buffer.dirty() {
            self.error =
                Some("Unsaved changes — save with Ctrl+S before switching workspace".into());
            return;
        }
        if let Some(root) = rfd::FileDialog::new().pick_folder() {
            self.open_workspace(root);
        }
    }

    fn open_workspace(&mut self, root: PathBuf) {
        if self.buffer.dirty() {
            self.error =
                Some("Unsaved changes — save with Ctrl+S before switching workspace".into());
            return;
        }
        self.workspace_root = Some(root.clone());
        self.workspace = None;
        self.workspace_error = None;
        self.workspace_worker.scan(root);
        self.switcher.open = true;
        self.switcher.query.clear();
        self.switcher.selected = 0;
        self.switcher.focus_query = true;
    }

    fn open_switcher(&mut self) {
        self.switcher.open = true;
        self.switcher.query.clear();
        self.switcher.selected = 0;
        self.switcher.focus_query = true;
    }

    fn record_open(&mut self, path: &Path) {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let now = unix_now();
        if let Some(entry) = self.recent.iter_mut().find(|entry| entry.path == path) {
            entry.opens = entry.opens.saturating_add(1);
            entry.last_open = now;
        } else {
            self.recent.push(RecentEntry {
                path,
                opens: 1,
                last_open: now,
            });
        }
        self.recent.sort_by(|a, b| b.last_open.cmp(&a.last_open));
        self.recent.truncate(RECENT_LIMIT);
        persist_recent(&self.recent);
    }

    fn search_matches(&self) -> Vec<FileMatch> {
        self.workspace
            .as_ref()
            .map(|index| {
                index.search(
                    &self.switcher.query,
                    &self.recent,
                    unix_now(),
                    SWITCHER_LIMIT,
                )
            })
            .unwrap_or_default()
    }

    fn update_switcher_keys(&mut self, ui: &mut egui::Ui) -> Option<PathBuf> {
        if !self.switcher.open {
            return None;
        }
        let escape = ui.input(|i| i.key_pressed(Key::Escape));
        if escape {
            ui.input_mut(|i| {
                let modifiers = i.modifiers;
                i.consume_key(modifiers, Key::Escape)
            });
            self.switcher.open = false;
            return None;
        }

        let down = ui.input_mut(|i| {
            let modifiers = i.modifiers;
            i.consume_key(modifiers, Key::ArrowDown)
        });
        let up = ui.input_mut(|i| {
            let modifiers = i.modifiers;
            i.consume_key(modifiers, Key::ArrowUp)
        });
        let enter = ui.input_mut(|i| {
            let modifiers = i.modifiers;
            i.consume_key(modifiers, Key::Enter)
        });

        let matches = self.search_matches();
        if down && !matches.is_empty() {
            self.switcher.selected = (self.switcher.selected + 1).min(matches.len() - 1);
        } else if up {
            self.switcher.selected = self.switcher.selected.saturating_sub(1);
        }
        if enter {
            if let Some(file) = matches.get(self.switcher.selected) {
                return Some(file.path.clone());
            }
        }
        None
    }

    #[allow(deprecated)] // egui Modal/TextEdit currently need stable Id values
    fn show_switcher(&mut self, ctx: &egui::Context) -> Option<PathBuf> {
        if !self.switcher.open {
            return None;
        }
        let matches = self.search_matches();
        if matches.is_empty() {
            self.switcher.selected = 0;
        } else {
            self.switcher.selected = self.switcher.selected.min(matches.len() - 1);
        }

        let mut chosen = None;
        let frame = Frame::NONE
            .fill(self.theme.bg)
            .stroke(Stroke::new(1.0, self.theme.hairline))
            .corner_radius(8)
            .inner_margin(Margin::same(16));
        egui::Modal::new(egui::Id::new("hush-file-switcher"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(590.0);
                ui.label(
                    egui::RichText::new("Find a file")
                        .small()
                        .color(self.theme.muted),
                );
                ui.add_space(8.0);
                let response = ui.add(
                    TextEdit::singleline(&mut self.switcher.query)
                        .id(egui::Id::new("hush-file-query"))
                        .font(self.theme.font_id())
                        .hint_text("Type to search this workspace…")
                        .desired_width(f32::INFINITY),
                );
                if self.switcher.focus_query {
                    response.request_focus();
                    self.switcher.focus_query = false;
                }
                ui.add_space(10.0);

                if self.workspace.is_none() {
                    let message = if let Some(error) = &self.workspace_error {
                        error.as_str()
                    } else if self.workspace_root.is_some() {
                        "Indexing workspace…"
                    } else {
                        "Open a workspace with Ctrl+Shift+O"
                    };
                    ui.label(egui::RichText::new(message).color(self.theme.muted));
                } else if matches.is_empty() {
                    ui.label(egui::RichText::new("No matching files").color(self.theme.muted));
                } else {
                    for (index, file) in matches.iter().enumerate() {
                        let selected = index == self.switcher.selected;
                        let text = egui::RichText::new(&file.display)
                            .font(self.theme.font_id())
                            .color(if selected {
                                self.theme.fg
                            } else {
                                self.theme.muted
                            });
                        let response = ui.selectable_label(selected, text);
                        if response.clicked() {
                            chosen = Some(file.path.clone());
                        }
                    }
                }
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("↑↓ select   ↵ open   esc close")
                        .small()
                        .color(self.theme.muted),
                );
            });
        chosen
    }

    fn save(&mut self) {
        let path = match self.buffer.path() {
            Some(p) => Some(p.to_path_buf()),
            None => rfd::FileDialog::new()
                .set_file_name("untitled.txt")
                .save_file(),
        };
        let Some(path) = path else { return };
        match fs::save_atomic(&path, &self.buffer.text()) {
            Ok(()) => {
                self.buffer.set_path(Some(path.clone()));
                self.buffer.set_clean();
                self.error = None;
                self.record_open(&path);
                self.request_highlight(true);
            }
            Err(e) => {
                self.error = Some(format!("couldn't save: {e}"));
            }
        }
    }

    fn status_strip(&self, ui: &mut egui::Ui) {
        let (line, col) = self.buffer.line_col(self.editor.cursor.head);
        egui::Panel::bottom("status")
            .exact_size(22.0)
            .frame(egui::Frame::NONE.fill(self.theme.bg))
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let muted = |s: String| egui::RichText::new(s).small().color(self.theme.muted);

                    ui.label(muted(self.file_label()));
                    if self.buffer.dirty() {
                        ui.label(egui::RichText::new("●").small().color(self.theme.accent));
                    }
                    ui.label(muted(format!("Ln {}, Col {}", line + 1, col + 1)));
                    ui.label(muted(format!("{} lines", self.buffer.line_count())));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(muted("hush 0.3.0".to_string()));
                    });
                });
            });
    }
}

#[cfg(test)]
impl Hush {
    pub(crate) fn spans(&self) -> Option<&[Span]> {
        self.highlight.spans.as_deref().map(|v| v.as_slice())
    }

    pub(crate) fn cursor_head(&self) -> usize {
        self.editor.cursor_head()
    }

    pub(crate) fn buffer_text(&self) -> String {
        self.buffer.text()
    }

    pub(crate) fn line_col(&self) -> (usize, usize) {
        self.buffer.line_col(self.editor.cursor_head())
    }

    pub(crate) fn line_count(&self) -> usize {
        self.buffer.line_count()
    }

    pub(crate) fn line_content(&self, i: usize) -> String {
        self.buffer.line(i)
    }

    /// Styles covering a line, as (start_col_in_line, style) boundaries.
    pub(crate) fn line_styles(&self, line: usize) -> Vec<(usize, Style)> {
        let mut out = vec![(0usize, Style::Normal)];
        if let Some(spans) = self.spans() {
            let start = self.buffer.line_start_char(line);
            let end = start + self.buffer.line_len(line);
            for s in spans {
                if s.end <= start || s.start >= end {
                    continue;
                }
                let col = s.start.max(start) - start;
                if out.last().map(|(c, _)| *c) != Some(col) {
                    out.push((col, s.style));
                } else {
                    *out.last_mut().unwrap() = (col, s.style);
                }
            }
        }
        out
    }

    /// Screen position for aiming a synthetic click at document (line, col).
    pub(crate) fn click_pos(&self, line: usize, col: usize) -> Option<eframe::egui::Pos2> {
        self.editor.doc_pos_of(line, col)
    }

    pub(crate) fn start_workspace_for_test(&mut self, root: PathBuf) {
        self.open_workspace(root);
    }

    pub(crate) fn workspace_ready(&self) -> bool {
        self.workspace.is_some()
    }

    pub(crate) fn switcher_open(&self) -> bool {
        self.switcher.open
    }

    pub(crate) fn switcher_results(&self) -> Vec<String> {
        self.search_matches()
            .into_iter()
            .map(|file| file.display)
            .collect()
    }

    pub(crate) fn current_path(&self) -> Option<PathBuf> {
        self.buffer.path().map(Path::to_path_buf)
    }
}

impl eframe::App for Hush {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        if ui.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(Key::O)) {
            self.pick_workspace();
        }
        // App-level shortcuts (the editor ignores them via the ctrl guard).
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::S)) {
            self.save();
        }
        if ui.input(|i| i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(Key::O)) {
            self.pick_file();
        }
        if !self.switcher.open && ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::P)) {
            self.open_switcher();
        }

        if let Some(result) = self.workspace_worker.poll() {
            match result {
                Ok(index) => {
                    self.workspace_root = Some(index.root().to_path_buf());
                    self.workspace = Some(index);
                    self.workspace_error = None;
                    self.switcher.selected = 0;
                }
                Err(error) => self.workspace_error = Some(error),
            }
        }

        if let Some(path) = self.update_switcher_keys(ui) {
            self.switcher.open = false;
            self.open_file(path);
        }

        self.status_strip(ui);
        let editor_interactive = !self.switcher.open;

        let interaction = egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.theme.bg))
            .show(ui, |ui| {
                editor::show(
                    &mut self.editor,
                    &mut self.buffer,
                    ui,
                    &self.theme,
                    &mut self.highlight.spans,
                    editor_interactive,
                )
            })
            .inner;

        if !interaction.edits.is_empty() {
            self.last_edit = Some(Instant::now());
            self.highlight.invalidate();
        }

        // Debounced rehighlight after typing pauses.
        if self
            .last_edit
            .is_some_and(|t| t.elapsed() >= HIGHLIGHT_DEBOUNCE)
        {
            self.last_edit = None;
            self.request_highlight(false);
        }

        // Fresh spans from the worker?
        if self.highlight.poll() {
            editor::clear_galleys(&mut self.editor);
        }

        if let Some(path) = self.show_switcher(ui.ctx()) {
            self.switcher.open = false;
            self.open_file(path);
        }

        // Errors float bottom-right, quiet.
        if let Some(err) = &self.error {
            egui::Area::new(egui::Id::unique("error"))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -34.0])
                .show(ui.ctx(), |ui| {
                    egui::Frame::NONE
                        .fill(self.theme.bg)
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(err).color(self.theme.accent));
                        });
                });
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(not(test))]
fn recent_file_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("hush").join("recent.json"))
}

#[cfg(not(test))]
fn load_recent() -> Vec<RecentEntry> {
    let Some(path) = recent_file_path() else {
        return Vec::new();
    };
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

#[cfg(test)]
fn load_recent() -> Vec<RecentEntry> {
    Vec::new()
}

#[cfg(not(test))]
fn persist_recent(recent: &[RecentEntry]) {
    let Some(path) = recent_file_path() else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    if let Ok(json) = serde_json::to_string_pretty(recent) {
        let _ = fs::save_atomic(&path, &json);
    }
}

#[cfg(test)]
fn persist_recent(_recent: &[RecentEntry]) {}
