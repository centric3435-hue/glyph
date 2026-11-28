//! A small real terminal: ConPTY on Windows, parsed with `vt100`, painted
//! directly into egui. One session, no tabs — the shell prompt is the UI.

use eframe::egui::{self, Align2, Color32, Event, FontId, Key, Pos2, Rect, Sense, Stroke, Vec2};
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::thread;
use vt100::{Color, Parser};

use crate::theme::Theme;

const SCROLLBACK: usize = 5_000;
const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 8.0;

/// A short, calm PowerShell prompt: just the folder name.
const PS_PROMPT: &str = r#"function global:prompt { $p = (Get-Location).Path; $leaf = Split-Path -Leaf $p; if ([string]::IsNullOrEmpty($leaf)) { $leaf = $p.TrimEnd('\') }; "$leaf> " }"#;

enum ReaderEvent {
    Output(Vec<u8>),
    Exited,
}

struct PtyBackend {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    events: Receiver<ReaderEvent>,
}

enum Backend {
    Pty(PtyBackend),
    Mock { written: Vec<u8> },
}

#[derive(Clone, Copy, Debug)]
struct Selection {
    anchor: (u16, u16),
    head: (u16, u16),
}

pub struct TerminalState {
    parser: Parser,
    backend: Backend,
    rows: u16,
    cols: u16,
    exited: bool,
    selection: Option<Selection>,
}

impl TerminalState {
    /// Start a shell in `cwd`. `shell` overrides auto-detection.
    pub fn spawn(
        cwd: &Path,
        shell: Option<Vec<String>>,
        rows: u16,
        cols: u16,
        wake: egui::Context,
    ) -> std::io::Result<Self> {
        let rows = rows.max(3);
        let cols = cols.max(10);
        let size = PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let candidates = shell_candidates(shell);
        let pty_system = native_pty_system();
        let mut last_error = String::from("no shell available");

        for (program, args) in candidates {
            let pair = match pty_system.openpty(size) {
                Ok(pair) => pair,
                Err(error) => {
                    last_error = error.to_string();
                    continue;
                }
            };
            let mut command = CommandBuilder::new(&program);
            command.args(&args);
            command.cwd(cwd);
            command.env("TERM", "xterm-256color");
            command.env("COLORTERM", "truecolor");
            command.env("GLYPH_TERMINAL", "1");
            let child = match pair.slave.spawn_command(command) {
                Ok(child) => child,
                Err(error) => {
                    last_error = error.to_string();
                    continue;
                }
            };
            drop(pair.slave);

            let reader = match pair.master.try_clone_reader() {
                Ok(reader) => reader,
                Err(error) => {
                    last_error = error.to_string();
                    let _ = pair.master; // drop closes the pty
                    continue;
                }
            };
            let writer = match pair.master.take_writer() {
                Ok(writer) => writer,
                Err(error) => {
                    last_error = error.to_string();
                    continue;
                }
            };

            let (tx, events) = channel();
            thread::Builder::new()
                .name("glyph-terminal".into())
                .spawn(move || {
                    let mut reader = reader;
                    let mut buffer = [0u8; 8192];
                    loop {
                        match reader.read(&mut buffer) {
                            Ok(0) => break,
                            Ok(count) => {
                                if tx
                                    .send(ReaderEvent::Output(buffer[..count].to_vec()))
                                    .is_err()
                                {
                                    return;
                                }
                                wake.request_repaint();
                            }
                            Err(_) => break,
                        }
                    }
                    let _ = tx.send(ReaderEvent::Exited);
                    wake.request_repaint();
                })
                .expect("spawn terminal reader");

            let parser = Parser::new(nz(rows), nz(cols), SCROLLBACK);
            return Ok(Self {
                parser,
                backend: Backend::Pty(PtyBackend {
                    master: pair.master,
                    writer,
                    child,
                    events,
                }),
                rows,
                cols,
                exited: false,
                selection: None,
            });
        }

        Err(std::io::Error::other(last_error))
    }

    /// Backend-less terminal used by UI tests.
    pub fn mock(rows: u16, cols: u16) -> Self {
        Self {
            parser: Parser::new(nz(rows.max(3)), nz(cols.max(10)), SCROLLBACK),
            backend: Backend::Mock {
                written: Vec::new(),
            },
            rows: rows.max(3),
            cols: cols.max(10),
            exited: false,
            selection: None,
        }
    }

    pub fn feed_for_test(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub fn contents_for_test(&self) -> String {
        self.parser.screen().contents()
    }

    pub fn captured_for_test(&self) -> &[u8] {
        match &self.backend {
            Backend::Mock { written } => written,
            Backend::Pty(_) => &[],
        }
    }

    pub fn exited(&self) -> bool {
        self.exited
    }

    pub fn poll(&mut self) {
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut exited = false;
        if let Backend::Pty(pty) = &mut self.backend {
            loop {
                match pty.events.try_recv() {
                    Ok(ReaderEvent::Output(bytes)) => chunks.push(bytes),
                    Ok(ReaderEvent::Exited) => {
                        exited = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        exited = true;
                        break;
                    }
                }
            }
        }
        for bytes in chunks {
            self.parser.process(&bytes);
            self.answer_queries(&bytes);
            self.selection = None;
        }
        if exited {
            self.exited = true;
        }
    }

    /// ConPTY asks the terminal for its cursor position (DSR) before it
    /// starts a child; without an answer the output stalls.
    fn answer_queries(&mut self, bytes: &[u8]) {
        let contains = |needle: &[u8]| bytes.windows(needle.len()).any(|window| window == needle);
        let mut response = Vec::new();
        if contains(b"\x1b[6n") {
            let (row, col) = self.parser.screen().cursor_position();
            response.extend_from_slice(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes());
        }
        if contains(b"\x1b[5n") {
            response.extend_from_slice(b"\x1b[0n");
        }
        if contains(b"\x1b[c") || contains(b"\x1b[0c") {
            response.extend_from_slice(b"\x1b[?1;2c");
        }
        if response.is_empty() {
            return;
        }
        match &mut self.backend {
            Backend::Pty(pty) => {
                let _ = pty.writer.write_all(&response);
                let _ = pty.writer.flush();
            }
            Backend::Mock { written } => written.extend_from_slice(&response),
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if self.exited {
            return;
        }
        match &mut self.backend {
            Backend::Pty(pty) => {
                let _ = pty.writer.write_all(bytes);
                let _ = pty.writer.flush();
            }
            Backend::Mock { written } => written.extend_from_slice(bytes),
        }
        self.scroll_to_bottom();
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        let rows = rows.max(3);
        let cols = cols.max(10);
        if rows == self.rows && cols == self.cols {
            return;
        }
        self.rows = rows;
        self.cols = cols;
        self.parser.set_size(nz(rows), nz(cols));
        if let Backend::Pty(pty) = &self.backend {
            let _ = pty.master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
    }

    fn scroll_to_bottom(&mut self) {
        if self.parser.screen().scrollback() != 0 {
            self.parser.screen_mut().set_scrollback(0);
        }
    }

    fn scroll(&mut self, lines: i32) {
        let current = self.parser.screen().scrollback() as i32;
        let max = self.parser.screen().scrollback_len() as i32;
        let next = (current + lines).clamp(0, max) as usize;
        self.parser.screen_mut().set_scrollback(next);
    }

    fn app_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    fn selected_text(&self) -> Option<String> {
        let selection = self.selection?;
        let (start, end) = normalize_selection(selection);
        let screen = self.parser.screen();
        let mut out = String::new();
        for row in start.0..=end.0 {
            let first = if row == start.0 { start.1 } else { 0 };
            let last = if row == end.0 {
                end.1
            } else {
                self.cols.saturating_sub(1)
            };
            let mut line = String::new();
            for col in first..=last {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                line.push_str(cell.contents());
            }
            out.push_str(line.trim_end());
            if row != end.0 {
                out.push('\n');
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// Handle terminal keyboard input. Called before app shortcuts so the
    /// shell owns Ctrl+P, Ctrl+C (interrupt), readline keys, etc.
    pub fn handle_input(&mut self, ui: &mut egui::Ui) {
        let events = ui.input(|i| i.events.clone());
        let modifiers = ui.input(|i| i.modifiers);
        let mut wrote = false;

        for event in &events {
            match event {
                Event::Text(text) => {
                    if modifiers.ctrl || modifiers.alt {
                        continue;
                    }
                    if text == "\t" || text == "\r" || text == "\n" {
                        continue;
                    }
                    self.write(text.as_bytes());
                    wrote = true;
                }
                Event::Copy => {
                    // egui-winit turns Ctrl+C into Copy; in a terminal that
                    // must interrupt, not copy.
                    self.write(&[0x03]);
                    wrote = true;
                }
                Event::Cut => {
                    self.write(&[0x18]);
                    wrote = true;
                }
                Event::Paste(text) => {
                    self.paste(text);
                    wrote = true;
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers: mods,
                    ..
                } => {
                    if mods.ctrl && mods.shift && *key == Key::C {
                        if let Some(text) = self.selected_text() {
                            ui.ctx().copy_text(text);
                        }
                        continue;
                    }
                    if mods.ctrl && mods.shift && *key == Key::V {
                        continue;
                    }
                    if mods.ctrl {
                        if let Some(sequence) = modified_key(*key, if mods.shift { 6 } else { 5 }) {
                            self.write(&sequence);
                            wrote = true;
                        } else if let Some(byte) = control_byte(*key) {
                            self.write(&[byte]);
                            wrote = true;
                        }
                    } else if mods.alt {
                        if let Some(sequence) = modified_key(*key, if mods.shift { 4 } else { 3 }) {
                            self.write(&sequence);
                            wrote = true;
                        } else if let Some(ch) = key_char(*key) {
                            self.write(&[0x1b, ch]);
                            wrote = true;
                        } else if let Some(sequence) =
                            special_key(*key, self.app_cursor(), mods.shift)
                        {
                            self.write(&[0x1b]);
                            self.write(&sequence);
                            wrote = true;
                        }
                    } else if let Some(sequence) = special_key(*key, self.app_cursor(), mods.shift)
                    {
                        self.write(&sequence);
                        wrote = true;
                    }
                }
                _ => {}
            }
        }

        if wrote {
            self.scroll_to_bottom();
        }
        ui.input_mut(|i| {
            i.events.retain(|event| {
                !matches!(
                    event,
                    Event::Text(_) | Event::Key { .. } | Event::Copy | Event::Cut | Event::Paste(_)
                )
            })
        });
    }

    fn paste(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n");
        let payload = if self.parser.screen().bracketed_paste() {
            format!("\x1b[200~{normalized}\x1b[201~")
        } else {
            normalized.replace('\n', "\r")
        };
        self.write(payload.as_bytes());
    }

    /// Draw the terminal and handle mouse selection/scroll. Returns true when
    /// the user clicked it and it should take keyboard focus.
    pub fn show(&mut self, ui: &mut egui::Ui, theme: &Theme, focused: bool) -> bool {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, theme.bg);

        let font = FontId::monospace((theme.font_size - 2.0).max(12.0));
        let char_w = ui.fonts_mut(|fonts| fonts.glyph_width(&font, 'M')).max(1.0);
        let row_h = ui.fonts_mut(|fonts| fonts.row_height(&font)).max(1.0);

        let origin = rect.min + Vec2::new(PAD_X, PAD_Y);
        let usable_w = (rect.width() - PAD_X * 2.0).max(char_w);
        let usable_h = (rect.height() - PAD_Y * 2.0).max(row_h);
        let cols = ((usable_w / char_w).floor() as u16).max(10);
        let rows = ((usable_h / row_h).floor() as u16).max(3);
        self.resize(rows, cols);

        if response.hovered() {
            let delta = ui.input(|i| i.smooth_scroll_delta.y);
            if delta.abs() > 0.1 {
                let lines = (delta / row_h).round() as i32;
                if lines != 0 {
                    self.scroll(lines);
                }
            }
        }

        if response.drag_started() {
            if let Some(pos) = response.interact_pointer_pos() {
                if let Some(cell) = cell_at(pos, origin, char_w, row_h, rows, cols) {
                    self.selection = Some(Selection {
                        anchor: cell,
                        head: cell,
                    });
                }
            }
        } else if response.dragged() {
            if let Some(pos) = response.interact_pointer_pos() {
                if let Some(cell) = cell_at(pos, origin, char_w, row_h, rows, cols) {
                    if let Some(selection) = &mut self.selection {
                        selection.head = cell;
                    }
                }
            }
        } else if response.clicked() {
            self.selection = None;
        }

        let selection = self.selection.map(normalize_selection);
        let scrollback = self.parser.screen().scrollback();
        let screen = self.parser.screen();
        let selection_fill = Color32::from_rgba_unmultiplied(
            theme.accent.r(),
            theme.accent.g(),
            theme.accent.b(),
            60,
        );

        for row in 0..rows {
            let mut col = 0u16;
            while col < cols {
                let Some(first) = screen.cell(row, col) else {
                    break;
                };
                if first.is_wide_continuation() {
                    col += 1;
                    continue;
                }
                let (fg, bg, underline) = resolve_cell(theme, first);
                let run_selected = selection
                    .as_ref()
                    .is_some_and(|(start, end)| in_selection(row, col, *start, *end));
                let fill = if run_selected { selection_fill } else { bg };
                let start = col;
                let mut text = String::new();

                while col < cols {
                    let Some(cell) = screen.cell(row, col) else {
                        break;
                    };
                    if cell.is_wide_continuation() {
                        break;
                    }
                    let selected = selection
                        .as_ref()
                        .is_some_and(|(start, end)| in_selection(row, col, *start, *end));
                    let (cell_fg, cell_bg, cell_underline) = resolve_cell(theme, cell);
                    let cell_fill = if selected { selection_fill } else { cell_bg };
                    if cell_fg != fg || cell_fill != fill || cell_underline != underline {
                        break;
                    }
                    let contents = cell.contents();
                    if contents.is_empty() {
                        text.push(' ');
                    } else {
                        text.push_str(contents);
                    }
                    col += if cell.is_wide() { 2 } else { 1 };
                }

                let run_rect = Rect::from_min_size(
                    Pos2::new(
                        origin.x + start as f32 * char_w,
                        origin.y + row as f32 * row_h,
                    ),
                    Vec2::new(char_w * (col - start) as f32, row_h),
                );
                if fill != theme.bg {
                    painter.rect_filled(run_rect, 0.0, fill);
                }
                if !text.trim().is_empty() {
                    painter.text(
                        Pos2::new(run_rect.left(), run_rect.center().y),
                        Align2::LEFT_CENTER,
                        text,
                        font.clone(),
                        if first.dim() {
                            blend(fg, theme.bg, 0.45)
                        } else {
                            fg
                        },
                    );
                }
                if underline {
                    painter.hline(
                        run_rect.x_range(),
                        run_rect.bottom() - 2.0,
                        Stroke::new(1.0, fg),
                    );
                }
            }
        }

        if !screen.hide_cursor() && scrollback == 0 {
            let (crow, ccol) = screen.cursor_position();
            if crow < rows && ccol < cols {
                let cursor = Rect::from_min_size(
                    Pos2::new(
                        origin.x + ccol as f32 * char_w,
                        origin.y + crow as f32 * row_h,
                    ),
                    Vec2::new(2.0, row_h),
                );
                painter.rect_filled(
                    cursor,
                    0.0,
                    if focused { theme.accent } else { theme.muted },
                );
            }
        }

        response.clicked() || response.drag_started()
    }
}

impl Drop for TerminalState {
    fn drop(&mut self) {
        if let Backend::Pty(pty) = &mut self.backend {
            let _ = pty.child.kill();
        }
    }
}

fn nz(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value.max(1)).unwrap()
}

fn shell_candidates(custom: Option<Vec<String>>) -> Vec<(String, Vec<String>)> {
    if let Some(mut custom) = custom {
        if !custom.is_empty() {
            let program = custom.remove(0);
            return vec![(program, custom)];
        }
    }
    if cfg!(windows) {
        vec![
            (
                "pwsh".to_string(),
                vec![
                    "-NoLogo".to_string(),
                    "-NoExit".to_string(),
                    "-Command".to_string(),
                    PS_PROMPT.to_string(),
                ],
            ),
            (
                "powershell.exe".to_string(),
                vec![
                    "-NoLogo".to_string(),
                    "-NoExit".to_string(),
                    "-Command".to_string(),
                    PS_PROMPT.to_string(),
                ],
            ),
            ("cmd.exe".to_string(), Vec::new()),
        ]
    } else {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        vec![(shell, Vec::new())]
    }
}

fn control_byte(key: Key) -> Option<u8> {
    Some(match key {
        Key::A => 1,
        Key::B => 2,
        Key::C => 3,
        Key::D => 4,
        Key::E => 5,
        Key::F => 6,
        Key::G => 7,
        Key::H => 8,
        Key::I => 9,
        Key::J => 10,
        Key::K => 11,
        Key::L => 12,
        Key::M => 13,
        Key::N => 14,
        Key::O => 15,
        Key::P => 16,
        Key::Q => 17,
        Key::R => 18,
        Key::S => 19,
        Key::T => 20,
        Key::U => 21,
        Key::V => 22,
        Key::W => 23,
        Key::X => 24,
        Key::Y => 25,
        Key::Z => 26,
        Key::OpenBracket => 27,
        Key::Backslash => 28,
        Key::CloseBracket => 29,
        Key::Space => 0,
        Key::Minus | Key::Slash => 31,
        _ => return None,
    })
}

fn key_char(key: Key) -> Option<u8> {
    Some(match key {
        Key::A => b'a',
        Key::B => b'b',
        Key::C => b'c',
        Key::D => b'd',
        Key::E => b'e',
        Key::F => b'f',
        Key::G => b'g',
        Key::H => b'h',
        Key::I => b'i',
        Key::J => b'j',
        Key::K => b'k',
        Key::L => b'l',
        Key::M => b'm',
        Key::N => b'n',
        Key::O => b'o',
        Key::P => b'p',
        Key::Q => b'q',
        Key::R => b'r',
        Key::S => b's',
        Key::T => b't',
        Key::U => b'u',
        Key::V => b'v',
        Key::W => b'w',
        Key::X => b'x',
        Key::Y => b'y',
        Key::Z => b'z',
        Key::Num0 => b'0',
        Key::Num1 => b'1',
        Key::Num2 => b'2',
        Key::Num3 => b'3',
        Key::Num4 => b'4',
        Key::Num5 => b'5',
        Key::Num6 => b'6',
        Key::Num7 => b'7',
        Key::Num8 => b'8',
        Key::Num9 => b'9',
        _ => return None,
    })
}

fn modified_key(key: Key, modifier: u8) -> Option<Vec<u8>> {
    let code = match key {
        Key::ArrowUp => 'A',
        Key::ArrowDown => 'B',
        Key::ArrowRight => 'C',
        Key::ArrowLeft => 'D',
        Key::Home => 'H',
        Key::End => 'F',
        _ => return None,
    };
    Some(format!("\x1b[1;{modifier}{code}").into_bytes())
}

fn special_key(key: Key, app_cursor: bool, shift: bool) -> Option<Vec<u8>> {
    let bytes = match key {
        Key::Enter => b"\r".to_vec(),
        Key::Tab if shift => b"\x1b[Z".to_vec(),
        Key::Tab => b"\t".to_vec(),
        Key::Backspace => b"\x7f".to_vec(),
        Key::Escape => b"\x1b".to_vec(),
        Key::ArrowUp if app_cursor => b"\x1bOA".to_vec(),
        Key::ArrowDown if app_cursor => b"\x1bOB".to_vec(),
        Key::ArrowRight if app_cursor => b"\x1bOC".to_vec(),
        Key::ArrowLeft if app_cursor => b"\x1bOD".to_vec(),
        Key::ArrowUp => b"\x1b[A".to_vec(),
        Key::ArrowDown => b"\x1b[B".to_vec(),
        Key::ArrowRight => b"\x1b[C".to_vec(),
        Key::ArrowLeft => b"\x1b[D".to_vec(),
        Key::Home if app_cursor => b"\x1bOH".to_vec(),
        Key::End if app_cursor => b"\x1bOF".to_vec(),
        Key::Home => b"\x1b[H".to_vec(),
        Key::End => b"\x1b[F".to_vec(),
        Key::Delete => b"\x1b[3~".to_vec(),
        Key::Insert => b"\x1b[2~".to_vec(),
        Key::PageUp => b"\x1b[5~".to_vec(),
        Key::PageDown => b"\x1b[6~".to_vec(),
        Key::F1 => b"\x1bOP".to_vec(),
        Key::F2 => b"\x1bOQ".to_vec(),
        Key::F3 => b"\x1bOR".to_vec(),
        Key::F4 => b"\x1bOS".to_vec(),
        Key::F5 => b"\x1b[15~".to_vec(),
        Key::F6 => b"\x1b[17~".to_vec(),
        Key::F7 => b"\x1b[18~".to_vec(),
        Key::F8 => b"\x1b[19~".to_vec(),
        Key::F9 => b"\x1b[20~".to_vec(),
        Key::F10 => b"\x1b[21~".to_vec(),
        Key::F11 => b"\x1b[23~".to_vec(),
        Key::F12 => b"\x1b[24~".to_vec(),
        _ => return None,
    };
    Some(bytes)
}

fn normalize_selection(selection: Selection) -> ((u16, u16), (u16, u16)) {
    let a = selection.anchor;
    let b = selection.head;
    if (a.0, a.1) <= (b.0, b.1) {
        (a, b)
    } else {
        (b, a)
    }
}

fn in_selection(row: u16, col: u16, start: (u16, u16), end: (u16, u16)) -> bool {
    (row > start.0 || (row == start.0 && col >= start.1))
        && (row < end.0 || (row == end.0 && col <= end.1))
}

fn cell_at(
    pos: Pos2,
    origin: Pos2,
    char_w: f32,
    row_h: f32,
    rows: u16,
    cols: u16,
) -> Option<(u16, u16)> {
    let x = pos.x - origin.x;
    let y = pos.y - origin.y;
    if x < 0.0 || y < 0.0 {
        return None;
    }
    let col = (x / char_w).floor() as u16;
    let row = (y / row_h).floor() as u16;
    if row >= rows || col >= cols {
        return None;
    }
    Some((row, col))
}

fn resolve_cell(theme: &Theme, cell: &vt100::Cell) -> (Color32, Color32, bool) {
    let mut fg = match cell.fgcolor() {
        Color::Default => theme.fg,
        Color::Idx(index) => ansi(theme, index),
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    };
    if cell.bold() {
        if let Color::Idx(index) = cell.fgcolor() {
            if index < 8 {
                fg = ansi(theme, index + 8);
            }
        }
    }
    let mut bg = match cell.bgcolor() {
        Color::Default => theme.bg,
        Color::Idx(index) => ansi(theme, index),
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    };
    if cell.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    (fg, bg, cell.underline())
}

fn ansi(theme: &Theme, index: u8) -> Color32 {
    if index >= 16 {
        return ansi_256(index);
    }
    let base = match index % 8 {
        0 => blend(theme.bg, theme.fg, 0.16),
        1 => theme.syntax.keyword,
        2 => theme.syntax.string,
        3 => theme.syntax.number,
        4 => theme.syntax.function,
        5 => theme.syntax.constant,
        6 => theme.syntax.kind,
        _ => theme.fg,
    };
    if index < 8 {
        base
    } else {
        blend(base, Color32::WHITE, 0.22)
    }
}

fn ansi_256(index: u8) -> Color32 {
    if index >= 232 {
        let level = 8 + (index - 232) * 10;
        return Color32::from_rgb(level, level, level);
    }
    if index >= 16 {
        let value = index - 16;
        let levels = [0u8, 95, 135, 175, 215, 255];
        let r = levels[(value / 36) as usize % 6];
        let g = levels[(value / 6) as usize % 6];
        let b = levels[value as usize % 6];
        return Color32::from_rgb(r, g, b);
    }
    Color32::from_rgb(200, 200, 200)
}

fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_keys_encode_like_a_terminal() {
        assert_eq!(control_byte(Key::C), Some(3));
        assert_eq!(control_byte(Key::D), Some(4));
        assert_eq!(control_byte(Key::OpenBracket), Some(27));
        assert_eq!(special_key(Key::Enter, false, false), Some(b"\r".to_vec()));
        assert_eq!(
            special_key(Key::ArrowUp, false, false),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            special_key(Key::ArrowUp, true, false),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(special_key(Key::Tab, false, true), Some(b"\x1b[Z".to_vec()));
    }

    #[test]
    fn selection_returns_visible_text() {
        let mut terminal = TerminalState::mock(5, 20);
        terminal.feed_for_test(b"library-system> hello\r\n");
        terminal.selection = Some(Selection {
            anchor: (0, 0),
            head: (0, 13),
        });
        assert_eq!(terminal.selected_text().as_deref(), Some("library-system"));
    }

    #[test]
    fn a_mock_terminal_captures_typed_bytes() {
        let mut terminal = TerminalState::mock(5, 20);
        terminal.write(b"dir\r");
        assert_eq!(terminal.captured_for_test(), b"dir\r");
    }

    #[test]
    #[ignore = "spawns the real PowerShell prompt"]
    fn powershell_prompt_shows_only_the_folder_name() {
        let cwd = std::env::current_dir().unwrap();
        let leaf = cwd.file_name().unwrap().to_string_lossy().into_owned();
        let expected = format!("{leaf}> ");
        let mut terminal = TerminalState::spawn(&cwd, None, 14, 100, egui::Context::default())
            .expect("spawn powershell");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut contents = String::new();
        while std::time::Instant::now() < deadline {
            terminal.poll();
            contents = terminal.parser.screen().contents();
            if contents.contains(&expected) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            contents.contains(&expected),
            "prompt should be the folder name ({expected:?}): {contents:?}"
        );
        assert!(
            !contents.contains("PS C:"),
            "prompt should not show the full path: {contents:?}"
        );
    }

    #[test]
    #[ignore = "spawns a real ConPTY shell"]
    fn real_pty_runs_a_command() {
        let (program, args) = if cfg!(windows) {
            (
                "cmd.exe".to_string(),
                vec!["/C".to_string(), "echo glyph-pty-ok".to_string()],
            )
        } else {
            (
                "sh".to_string(),
                vec!["-c".to_string(), "echo glyph-pty-ok".to_string()],
            )
        };
        let mut terminal = TerminalState::spawn(
            Path::new("."),
            Some(std::iter::once(program).chain(args).collect::<Vec<_>>()),
            10,
            60,
            egui::Context::default(),
        )
        .expect("spawn pty");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut found = false;
        while std::time::Instant::now() < deadline {
            terminal.poll();
            if terminal.parser.screen().contents().contains("glyph-pty-ok") {
                found = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            found,
            "pty output: {:?}",
            terminal.parser.screen().contents()
        );
    }
}
