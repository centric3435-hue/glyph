//! The app: one text surface + a whisper-thin status strip. Nothing else.

use crate::theme::Theme;
use eframe::egui;
use hush_core::buffer::Buffer;
use std::path::PathBuf;

pub struct Hush {
    theme: Theme,
    buffer: Option<Buffer>,
    file_label: String,
    error: Option<String>,
}

impl Hush {
    pub fn new(cc: &eframe::CreationContext<'_>, path: Option<PathBuf>) -> Self {
        let theme = Theme::default();
        theme.install(&cc.egui_ctx);

        let mut app = Self {
            theme,
            buffer: None,
            file_label: String::new(),
            error: None,
        };
        if let Some(p) = path {
            app.open_file(p);
        }
        app
    }

    fn open_file(&mut self, path: PathBuf) {
        match Buffer::open(&path) {
            Ok(buffer) => {
                self.file_label = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                self.buffer = Some(buffer);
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

    fn status_strip(&self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status")
            .exact_size(22.0)
            .frame(egui::Frame::NONE.fill(self.theme.bg))
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let muted =
                        |s: String| egui::RichText::new(s).small().color(self.theme.muted);

                    ui.label(muted(self.file_label.clone()));
                    if let Some(buffer) = &self.buffer {
                        ui.label(muted(format!("{} lines", buffer.line_count())));
                    }
                    ui.label(muted("read-only".to_string()));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(muted("hush 0.1.0".to_string()));
                    });
                });
            });
    }

    fn editor_surface(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);

        let Some(buffer) = self.buffer.as_ref() else {
            // Empty state: quiet, centered.
            ui.centered_and_justified(|ui| {
                ui.label(
                    egui::RichText::new("hush —  open a file:  hush <path>   or  Ctrl+O")
                        .color(self.theme.muted),
                );
            });
            if let Some(err) = &self.error {
                ui.label(egui::RichText::new(err).color(self.theme.accent));
            }
            return;
        };

        let font_id = self.theme.font_id();
        let row_height = ui.fonts_mut(|f| f.row_height(&font_id));
        let line_count = buffer.line_count();
        let (muted, fg) = (self.theme.muted, self.theme.fg);

        // Virtualized: only visible lines are laid out and painted.
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show_rows(ui, row_height, line_count, |ui, rows| {
                for row in rows {
                    let mut job = egui::text::LayoutJob::default();
                    job.append(
                        &format!("{:>5}  ", row + 1),
                        0.0,
                        egui::text::TextFormat::simple(font_id.clone(), muted),
                    );
                    job.append(
                        &buffer.line(row),
                        0.0,
                        egui::text::TextFormat::simple(font_id.clone(), fg),
                    );
                    ui.add(
                        egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
            });
    }
}

impl eframe::App for Hush {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        // Ctrl+O — the only door for now.
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::O)) {
            self.pick_file();
        }

        self.status_strip(ui);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.theme.bg))
            .show(ui, |ui| self.editor_surface(ui));
    }
}
