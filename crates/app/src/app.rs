//! The app: one text surface + a whisper-thin status strip. Nothing else.

use crate::editor::{self, EditorState};
use crate::highlight_worker::HighlightHandle;
use crate::theme::Theme;
use eframe::egui::{self, Key};
use hush_core::buffer::Buffer;
use hush_core::fs;
use hush_core::highlight::{lang_for_path, Style, Span};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const HIGHLIGHT_DEBOUNCE: Duration = Duration::from_millis(150);

pub struct Hush {
    theme: Theme,
    buffer: Buffer,
    editor: EditorState,
    highlight: HighlightHandle,
    last_edit: Option<Instant>,
    /// Span snapshots, one per undo group (parallel to the buffer's stack).
    undo_spans: Vec<Option<Arc<Vec<Span>>>>,
    redo_spans: Vec<Option<Arc<Vec<Span>>>>,
    error: Option<String>,
}

impl Hush {
    pub fn new(cc: &eframe::CreationContext<'_>, path: Option<PathBuf>) -> Self {
        let theme = Theme::default();
        theme.install(&cc.egui_ctx);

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
            undo_spans: Vec::new(),
            redo_spans: Vec::new(),
            error,
        };
        app.request_highlight(true);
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

    /// Keep highlight spans in step with the text:
    /// - Edit: shift/split spans around the change, extending the touched
    ///   span over newly typed text so nothing flashes white.
    /// - Undo/Redo: restore the exact span snapshot for that text state.
    fn sync_spans(&mut self, edits: &[editor::EditRecord]) {
        for record in edits {
            match record.kind {
                editor::EditKind::Edit => {
                    if record.new_group {
                        self.undo_spans.push(self.highlight.spans.clone());
                        self.redo_spans.clear();
                    }
                    self.shift_spans(record);
                }
                editor::EditKind::Undo => {
                    if let Some(snapshot) = self.undo_spans.pop() {
                        self.redo_spans.push(self.highlight.spans.clone());
                        self.highlight.spans = snapshot;
                    }
                }
                editor::EditKind::Redo => {
                    if let Some(snapshot) = self.redo_spans.pop() {
                        self.undo_spans.push(self.highlight.spans.clone());
                        self.highlight.spans = snapshot;
                    }
                }
            }
        }
    }

    /// Shift existing spans around one live edit.
    fn shift_spans(&mut self, record: &editor::EditRecord) {
        let Some(arc) = self.highlight.spans.as_mut() else {
            return;
        };
        let spans = Arc::make_mut(arc);
        let start = record.start;
        let edit_end = start + record.removed;
        let delta = record.inserted as isize - record.removed as isize;

        let mut out = Vec::with_capacity(spans.len() + 1);
        for s in spans.iter() {
            if s.end <= start {
                out.push(s.clone());
            } else if s.start >= edit_end {
                out.push(Span {
                    start: add_isize(s.start, delta),
                    end: add_isize(s.end, delta),
                    style: s.style,
                });
            } else {
                // Overlaps the edited range: keep the untouched head and tail.
                if s.start < start {
                    out.push(Span { start: s.start, end: start, style: s.style });
                }
                if s.end > edit_end {
                    out.push(Span {
                        start: add_isize(edit_end, delta),
                        end: add_isize(s.end, delta),
                        style: s.style,
                    });
                }
            }
        }

        // Typed text inherits the color of the token it continues: a span
        // ending exactly at the insertion point extends over the new text.
        // (Multi-line inserts can't inherit a single-line span.)
        if record.inserted > 0 && !record.multiline {
            for s in out.iter_mut() {
                if s.end == start && s.start < start {
                    s.end = start + record.inserted;
                    break;
                }
            }
        }

        out.retain(|s| s.end > s.start);
        *spans = out;
    }

    fn open_file(&mut self, path: PathBuf) {
        match Buffer::open(&path) {
            Ok(buffer) => {
                self.buffer = buffer;
                self.editor = EditorState::default();
                self.highlight.spans = None;
                self.undo_spans.clear();
                self.redo_spans.clear();
                self.last_edit = None;
                self.error = None;
                self.request_highlight(true);
            }
            Err(e) => self.error = Some(format!("couldn't open {}: {e}", path.display())),
        }
    }

    fn pick_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_file() {
            self.open_file(path);
        }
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
                    let muted =
                        |s: String| egui::RichText::new(s).small().color(self.theme.muted);

                    ui.label(muted(self.file_label()));
                    if self.buffer.dirty() {
                        ui.label(
                            egui::RichText::new("●")
                                .small()
                                .color(self.theme.accent),
                        );
                    }
                    ui.label(muted(format!("Ln {}, Col {}", line + 1, col + 1)));
                    ui.label(muted(format!("{} lines", self.buffer.line_count())));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(muted("hush 0.2.0".to_string()));
                    });
                });
            });
    }
}

fn add_isize(v: usize, d: isize) -> usize {
    (v as isize + d).max(0) as usize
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

    #[cfg(test)]
    pub(crate) fn editor_layout(&self) -> Option<crate::editor::Layout> {
        self.editor.layout()
    }
}

impl eframe::App for Hush {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        // App-level shortcuts (the editor ignores them via the ctrl guard).
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::S)) {
            self.save();
        }
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::O)) {
            self.pick_file();
        }

        self.status_strip(ui);

        let spans = self.highlight.spans.clone();
        let interaction = egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.theme.bg))
            .show(ui, |ui| {
                let spans: Option<&[Span]> = spans.as_deref().map(|v| v.as_slice());
                editor::show(&mut self.editor, &mut self.buffer, ui, &self.theme, spans)
            })
            .inner;

        if !interaction.edits.is_empty() {
            self.last_edit = Some(Instant::now());
            self.sync_spans(&interaction.edits);
        }

        // Debounced rehighlight after typing pauses.
        if self.last_edit.is_some_and(|t| t.elapsed() >= HIGHLIGHT_DEBOUNCE) {
            self.last_edit = None;
            self.request_highlight(false);
        }

        // Fresh spans from the worker?
        if self.highlight.poll() {
            editor::clear_galleys(&mut self.editor);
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
