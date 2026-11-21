//! The app: one text surface + a whisper-thin status strip. Nothing else.

use crate::editor::{self, EditorState};
use crate::theme::Theme;
use eframe::egui::{self, Key};
use hush_core::buffer::Buffer;
use hush_core::fs;
use std::path::PathBuf;

pub struct Hush {
    theme: Theme,
    buffer: Buffer,
    editor: EditorState,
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

        Self {
            theme,
            buffer,
            editor: EditorState::default(),
            error,
        }
    }

    fn file_label(&self) -> String {
        self.buffer
            .path()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".to_string())
    }

    fn open_file(&mut self, path: PathBuf) {
        match Buffer::open(&path) {
            Ok(buffer) => {
                self.buffer = buffer;
                self.editor = EditorState::default();
                self.error = None;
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
                self.buffer.set_path(Some(path));
                self.buffer.set_clean();
                self.error = None;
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
                        ui.label(muted("hush 0.1.0".to_string()));
                    });
                });
            });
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

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.theme.bg))
            .show(ui, |ui| {
                editor::show(&mut self.editor, &mut self.buffer, ui, &self.theme);
            });

        // Errors float bottom-right, quiet, they dismiss on the next action.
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
