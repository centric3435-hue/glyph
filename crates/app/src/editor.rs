//! The editor widget: custom-painted text with a real cursor, selection,
//! scrolling and keyboard handling. Only visible lines are laid out.

use eframe::egui::{
    self, Align2, Color32, Event, FontId, Key, Modifiers, Pos2, Rect, Sense, Vec2,
};
use hush_core::buffer::{self, Buffer};
use hush_core::cursor::Cursor;
use hush_core::highlight::Span;
use std::collections::HashMap;
use std::sync::Arc;

use crate::theme::Theme;

const LEFT_PAD: f32 = 16.0;
const GUTTER_GAP: f32 = 14.0;
const RIGHT_PAD: f32 = 48.0;

/// What changed this frame. The app uses these to keep highlight spans
/// in sync with the text (snapshots for undo, shifts for live edits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Edit,
    Undo,
    Redo,
}

#[derive(Clone, Copy, Debug)]
pub struct EditRecord {
    pub kind: EditKind,
    pub start: usize,
    pub removed: usize,
    pub inserted: usize,
    /// Inserted text contains a newline (can't inherit a single-line span).
    pub multiline: bool,
    /// This edit started a new undo group in the buffer.
    pub new_group: bool,
}

pub type EditLog = Vec<EditRecord>;

#[derive(Clone)]
pub struct Metrics {
    pub font_id: FontId,
    pub row_height: f32,
    pub char_width: f32,
}

/// Everything needed to map document coordinates to screen pixels.
/// Recorded every frame; tests use it to aim synthetic clicks.
#[derive(Clone, Copy)]
pub struct Layout {
    pub rect: Rect,
    pub m: RowMetrics,
    pub gutter_w: f32,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub total_lines: usize,
}

#[derive(Clone, Copy)]
pub struct RowMetrics {
    pub row_height: f32,
    pub char_width: f32,
}

pub struct EditorState {
    pub cursor: Cursor,
    /// Column the caret keeps when moving vertically.
    goal_col: Option<usize>,
    scroll_y: f32,
    scroll_x: f32,
    dragging: bool,
    /// Line index -> laid out galley; cleared on any edit or new spans.
    galleys: HashMap<usize, Arc<egui::Galley>>,
    /// Set when the caret moved; consumed to scroll it into view.
    reveal_cursor: bool,
    /// Geometry of the last frame (tests aim clicks with this).
    last_layout: Option<Layout>,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            cursor: Cursor::collapsed(0),
            goal_col: None,
            scroll_y: 0.0,
            scroll_x: 0.0,
            dragging: false,
            galleys: HashMap::new(),
            reveal_cursor: false,
            last_layout: None,
        }
    }
}

impl EditorState {
    /// Layout of the most recent frame.
    pub(crate) fn layout(&self) -> Option<Layout> {
        self.last_layout
    }

    pub(crate) fn cursor_head(&self) -> usize {
        self.cursor.head
    }

    /// Screen position of a document (line, col), same math the painter uses.
    pub(crate) fn screen_pos(&self, line: usize, col: usize) -> Option<Pos2> {
        let l = self.last_layout?;
        let x = text_left(l.rect, l.gutter_w) + col as f32 * l.m.char_width - self.scroll_x;
        let y = l.rect.top() + line as f32 * l.m.row_height - self.scroll_y;
        Some(Pos2::new(x, y))
    }

    /// Click at this screen position lands on document (line, col).
    pub(crate) fn doc_pos_of(&self, line: usize, col: usize) -> Option<Pos2> {
        self.screen_pos(line, col)
    }
}

pub fn metrics(ui: &egui::Ui, font_id: &FontId) -> Metrics {
    ui.fonts_mut(|f| Metrics {
        font_id: font_id.clone(),
        row_height: f.row_height(font_id),
        char_width: f.glyph_width(font_id, 'M'),
    })
}

fn gutter_width(m: &Metrics, line_count: usize) -> f32 {
    let digits = (line_count.max(1) as f32).log10().floor() as usize + 1;
    digits as f32 * m.char_width + GUTTER_GAP
}

// ---- coordinate mapping ------------------------------------------------------

fn text_left(rect: Rect, gutter_w: f32) -> f32 {
    rect.left() + LEFT_PAD + gutter_w
}

fn row_at(rect: Rect, m: &Metrics, scroll_y: f32, y: f32) -> usize {
    (((y - rect.top()) + scroll_y) / m.row_height).max(0.0).floor() as usize
}

fn col_at(m: &Metrics, text_left: f32, scroll_x: f32, x: f32) -> usize {
    (((x - text_left) + scroll_x) / m.char_width).max(0.0).round() as usize
}

// ---- the widget --------------------------------------------------------------

pub fn show(
    state: &mut EditorState,
    buffer: &mut Buffer,
    ui: &mut egui::Ui,
    theme: &Theme,
    spans: Option<&[Span]>,
) -> Interaction {
    let viewport = ui.available_size();
    let (rect, response) = ui.allocate_exact_size(viewport, Sense::click_and_drag());
    let font_id = theme.font_id();
    let m = metrics(ui, &font_id);
    let total_lines = buffer.line_count().max(1); // empty buffer renders as one line
    let gutter_w = gutter_width(&m, total_lines);
    let t_left = text_left(rect, gutter_w);

    state.last_layout = Some(Layout {
        rect,
        m: RowMetrics {
            row_height: m.row_height,
            char_width: m.char_width,
        },
        gutter_w,
        scroll_x: state.scroll_x,
        scroll_y: state.scroll_y,
        total_lines,
    });

    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(300)); // heartbeat: async highlight results
    let mut edits = EditLog::new();
    let prev_head = state.cursor.head;
    let prev_scroll_y = state.scroll_y;
    let events: Vec<Event> = ui.input(|i| i.events.clone());

    for event in events {
        match event {
            Event::Text(text) => {
                let mods = ui.input(|i| i.modifiers);
                if mods.ctrl || mods.alt || mods.mac_cmd {
                    continue; // shortcuts like Ctrl+S must not type "s"
                }
                if !text.is_empty() {
                    insert_text(state, buffer, &text, &mut edits);
                }
            }
            Event::Paste(text) => insert_text(state, buffer, &text, &mut edits),
            Event::Copy => {
                if state.cursor.is_selection() {
                    ui.ctx().copy_text(state.cursor.selected_text(buffer));
                }
            }
            Event::Cut => {
                if state.cursor.is_selection() {
                    ui.ctx().copy_text(state.cursor.selected_text(buffer));
                    delete_selection(state, buffer, &mut edits);
                }
            }
            Event::Key { key, pressed: true, modifiers, .. } => {
                if key == Key::Space {
                    eprintln!("hush dbg: Space key ctrl={}", modifiers.ctrl);
                }
                handle_key(state, buffer, key, modifiers, &m, viewport.y, &mut edits);
            }
            Event::MouseWheel { delta, .. } => {
                let content_h = total_lines as f32 * m.row_height;
                let max_scroll_y = (content_h - viewport.y).max(0.0);
                state.scroll_y = (state.scroll_y - delta.y * m.row_height).clamp(0.0, max_scroll_y);
                if delta.x != 0.0 {
                    state.scroll_x = (state.scroll_x - delta.x * m.row_height).max(0.0);
                }
            }
            _ => {}
        }
    }

    // ---- mouse -------------------------------------------------------------
    if response.clicked() {
        let pos = response.interact_pointer_pos().unwrap_or(rect.min);
        let row = row_at(rect, &m, state.scroll_y, pos.y);
        let col = col_at(&m, t_left, state.scroll_x, pos.x);
        state.cursor = Cursor::collapsed(buffer.char_of(row, col));
        state.goal_col = None;
        state.dragging = true;
        state.reveal_cursor = true;
    }
    if response.dragged() && state.dragging {
        if let Some(pos) = response.interact_pointer_pos() {
            let row = row_at(rect, &m, state.scroll_y, pos.y);
            let col = col_at(&m, t_left, state.scroll_x, pos.x);
            state.cursor.head = buffer.char_of(row, col);
            state.reveal_cursor = true;
        }
    }
    if response.drag_stopped() {
        state.dragging = false;
    }

    // Clamp the caret in case the buffer shrank under it (open/undo).
    let len = buffer.len_chars();
    state.cursor.anchor = state.cursor.anchor.min(len);
    state.cursor.head = state.cursor.head.min(len);

    reveal_cursor(state, buffer, &m, viewport);

    // Temporary diagnostics for the reported space/top-jump bug.
    if state.cursor.head == 0 && prev_head > 0 {
        eprintln!(
            "hush dbg: caret jumped to 0 (was {prev_head}) edits={edits:?} ctrl={}",
            ui.input(|i| i.modifiers.ctrl)
        );
    }
    if (state.scroll_y - prev_scroll_y).abs() > 5.0 * m.row_height {
        eprintln!(
            "hush dbg: scroll jumped {:.0} -> {:.0} (head {}, {:?})",
            prev_scroll_y,
            state.scroll_y,
            state.cursor.head,
            buffer.line_col(state.cursor.head)
        );
    }

    // ---- paint -------------------------------------------------------------
    let painter = ui.painter_at(rect);
    paint_selection(state, buffer, &painter, &m, rect, gutter_w, total_lines, theme);
    paint_text(ui.ctx(), state, buffer, &painter, &m, rect, gutter_w, total_lines, theme, spans);
    paint_cursor(state, buffer, &painter, &m, rect, gutter_w, total_lines, theme);

    let _ = !edits.is_empty();
    Interaction { edits }
}

pub struct Interaction {
    pub edits: EditLog,
}

/// Call when a fresh set of highlight spans arrives.
pub fn clear_galleys(state: &mut EditorState) {
    state.galleys.clear();
}

fn reveal_cursor(state: &mut EditorState, buffer: &Buffer, m: &Metrics, viewport: Vec2) {
    if !state.reveal_cursor {
        return;
    }
    state.reveal_cursor = false;
    let (line, col) = buffer.line_col(state.cursor.head);
    let y_top = line as f32 * m.row_height;
    let y_bottom = y_top + m.row_height;
    let max_scroll_y = ((buffer.line_count().max(1) as f32) * m.row_height - viewport.y).max(0.0);
    if y_top < state.scroll_y {
        state.scroll_y = y_top;
    } else if y_bottom > state.scroll_y + viewport.y {
        state.scroll_y = (y_bottom - viewport.y).min(max_scroll_y);
    }
    state.scroll_y = state.scroll_y.clamp(0.0, max_scroll_y);

    let x = col as f32 * m.char_width;
    if x < state.scroll_x {
        state.scroll_x = x;
    } else if x > state.scroll_x + viewport.x - RIGHT_PAD {
        state.scroll_x = (x - viewport.x + RIGHT_PAD).max(0.0);
    }
}

// ---- editing helpers -----------------------------------------------------------

fn insert_text(state: &mut EditorState, buffer: &mut Buffer, text: &str, edits: &mut EditLog) {
    let (a, b) = state.cursor.range();
    let new_group = buffer.edit(a, b, text);
    let inserted = text.chars().count();
    edits.push(EditRecord {
        kind: EditKind::Edit,
        start: a,
        removed: b - a,
        inserted,
        multiline: text.contains('\n'),
        new_group,
    });
    state.cursor = Cursor::collapsed(a + inserted);
    state.goal_col = None;
    state.galleys.clear();
    state.reveal_cursor = true;
}

fn delete_selection(state: &mut EditorState, buffer: &mut Buffer, edits: &mut EditLog) {
    if state.cursor.is_selection() {
        let (a, b) = state.cursor.range();
        let new_group = buffer.edit(a, b, "");
        edits.push(EditRecord {
            kind: EditKind::Edit,
            start: a,
            removed: b - a,
            inserted: 0,
            multiline: false,
            new_group,
        });
        state.cursor = Cursor::collapsed(a);
        state.goal_col = None;
        state.galleys.clear();
        state.reveal_cursor = true;
    }
}

fn after_undo(state: &mut EditorState, buffer: &Buffer) {
    state.galleys.clear();
    state.cursor = Cursor::collapsed(state.cursor.head.min(buffer.len_chars()));
    state.goal_col = None;
    state.reveal_cursor = true;
}

// ---- keyboard ------------------------------------------------------------------

fn handle_key(
    state: &mut EditorState,
    buffer: &mut Buffer,
    key: Key,
    mods: Modifiers,
    m: &Metrics,
    viewport_h: f32,
    edits: &mut EditLog,
) {
    let len = buffer.len_chars();

    let jump = |state: &mut EditorState, to: usize, select: bool| {
        if select {
            state.cursor.head = to;
        } else {
            state.cursor = Cursor::collapsed(to);
        }
        state.goal_col = None;
        state.reveal_cursor = true;
    };

    // ---- shortcuts ------------------------------------------------------
    if mods.ctrl {
        match key {
            Key::Z => {
                if mods.shift {
                    if let Some(e) = buffer.redo() {
                        edits.push(record_undo_redo(EditKind::Redo, &e));
                        state.cursor = Cursor::collapsed(e.start + e.inserted.chars().count());
                    }
                } else if let Some(e) = buffer.undo() {
                    edits.push(record_undo_redo(EditKind::Undo, &e));
                    state.cursor = Cursor::collapsed(e.start);
                }
                after_undo(state, buffer);
                return;
            }
            Key::Y => {
                if let Some(e) = buffer.redo() {
                    edits.push(record_undo_redo(EditKind::Redo, &e));
                    state.cursor = Cursor::collapsed(e.start + e.inserted.chars().count());
                }
                after_undo(state, buffer);
                return;
            }
            Key::A => {
                state.cursor = Cursor { anchor: 0, head: len };
                state.goal_col = None;
                state.reveal_cursor = true;
                return;
            }
            Key::ArrowLeft => {
                jump_word(state, buffer, false, mods.shift);
                return;
            }
            Key::ArrowRight => {
                jump_word(state, buffer, true, mods.shift);
                return;
            }
            Key::Home => {
                jump(state, 0, mods.shift);
                return;
            }
            Key::End => {
                jump(state, len, mods.shift);
                return;
            }
            _ => return, // Ctrl+S etc. handled by the app
        }
    }

    match key {
        Key::Enter => insert_text(state, buffer, "\n", edits),
        Key::Tab => insert_text(state, buffer, "    ", edits),
        Key::Backspace => {
            if state.cursor.is_selection() {
                delete_selection(state, buffer, edits);
            } else if state.cursor.head > 0 {
                let a = state.cursor.head - 1;
                let new_group = buffer.edit(a, state.cursor.head, "");
                edits.push(EditRecord {
                    kind: EditKind::Edit,
                    start: a,
                    removed: 1,
                    inserted: 0,
                    multiline: false,
                    new_group,
                });
                state.cursor = Cursor::collapsed(a);
                state.galleys.clear();
                state.reveal_cursor = true;
            }
            state.goal_col = None;
        }
        Key::Delete => {
            if state.cursor.is_selection() {
                delete_selection(state, buffer, edits);
            } else if state.cursor.head < len {
                let new_group = buffer.edit(state.cursor.head, state.cursor.head + 1, "");
                edits.push(EditRecord {
                    kind: EditKind::Edit,
                    start: state.cursor.head,
                    removed: 1,
                    inserted: 0,
                    multiline: false,
                    new_group,
                });
                state.galleys.clear();
                state.reveal_cursor = true;
            }
            state.goal_col = None;
        }
        Key::ArrowLeft => {
            if state.cursor.is_selection() && !mods.shift {
                let (a, _) = state.cursor.range();
                state.cursor = Cursor::collapsed(a);
            } else if state.cursor.head > 0 {
                jump(state, state.cursor.head - 1, mods.shift);
            }
        }
        Key::ArrowRight => {
            if state.cursor.is_selection() && !mods.shift {
                let (_, b) = state.cursor.range();
                state.cursor = Cursor::collapsed(b);
            } else if state.cursor.head < len {
                jump(state, state.cursor.head + 1, mods.shift);
            }
        }
        Key::ArrowUp | Key::ArrowDown => {
            let up = key == Key::ArrowUp;
            let (line, col) = buffer.line_col(state.cursor.head);
            let target = if up {
                line.saturating_sub(1)
            } else {
                (line + 1).min(buffer.line_count().saturating_sub(1))
            };
            let goal = *state.goal_col.get_or_insert(col);
            state.goal_col = Some(goal);
            if target != line {
                let to = buffer.char_of(target, goal);
                jump(state, to, mods.shift);
                state.goal_col = Some(goal);
            }
        }
        Key::Home => {
            let line = buffer.line_col(state.cursor.head).0;
            jump(state, buffer.line_start_char(line), mods.shift);
        }
        Key::End => {
            let line = buffer.line_col(state.cursor.head).0;
            jump(state, buffer.line_end_char(line), mods.shift);
        }
        Key::PageUp => {
            let rows = (viewport_h / m.row_height).max(1.0) as usize;
            let (line, col) = buffer.line_col(state.cursor.head);
            let to = buffer.char_of(line.saturating_sub(rows), col);
            jump(state, to, mods.shift);
        }
        Key::PageDown => {
            let rows = (viewport_h / m.row_height).max(1.0) as usize;
            let (line, col) = buffer.line_col(state.cursor.head);
            let to = buffer.char_of((line + rows).min(buffer.line_count().saturating_sub(1)), col);
            jump(state, to, mods.shift);
        }
        _ => {}
    }
}

/// Record an undo/redo's applied change for span snapshot restore.
fn record_undo_redo(kind: EditKind, e: &hush_core::buffer::Edit) -> EditRecord {
    EditRecord {
        kind,
        start: e.start,
        removed: e.removed.chars().count(),
        inserted: e.inserted.chars().count(),
        multiline: e.inserted.contains('\n'),
        new_group: true,
    }
}

fn jump_word(state: &mut EditorState, buffer: &Buffer, forward: bool, select: bool) {
    let to = if forward {
        buffer::word_next(buffer, state.cursor.head)
    } else {
        buffer::word_prev(buffer, state.cursor.head)
    };
    if select {
        state.cursor.head = to;
    } else {
        state.cursor = Cursor::collapsed(to);
    }
    state.goal_col = None;
    state.reveal_cursor = true;
}

// ---- painting -------------------------------------------------------------------

fn line_galley(
    ctx: &egui::Context,
    state: &mut EditorState,
    buffer: &Buffer,
    m: &Metrics,
    theme: &Theme,
    row: usize,
    spans: Option<&[Span]>,
) -> Arc<egui::Galley> {
    if let Some(g) = state.galleys.get(&row) {
        return g.clone();
    }

    let text = buffer.line(row);
    let line_start = buffer.line_start_char(row);
    let line_end = line_start + text.chars().count();

    let mut job = egui::text::LayoutJob::default();
    let mut consumed = 0usize;

    if let Some(spans) = spans {
        let mut idx = spans.partition_point(|s| s.end <= line_start);
        while idx < spans.len() && spans[idx].start < line_end {
            let span = &spans[idx];
            let s = span.start.max(line_start) - line_start;
            let e = span.end.min(line_end) - line_start;
            idx += 1;
            if e <= s || e <= consumed {
                continue;
            }
            let s = s.max(consumed);
            if s > consumed {
                job.append(
                    &text[consumed..s],
                    0.0,
                    egui::text::TextFormat::simple(m.font_id.clone(), theme.fg),
                );
            }
            job.append(
                &text[s..e],
                0.0,
                egui::text::TextFormat::simple(m.font_id.clone(), theme.style_color(span.style)),
            );
            consumed = e;
        }
    }
    if consumed < text.len() {
        job.append(
            &text[consumed..],
            0.0,
            egui::text::TextFormat::simple(m.font_id.clone(), theme.fg),
        );
    }

    let galley = ctx.fonts_mut(|f| f.layout_job(job));
    state.galleys.insert(row, galley.clone());
    galley
}

fn paint_text(
    ctx: &egui::Context,
    state: &mut EditorState,
    buffer: &Buffer,
    painter: &egui::Painter,
    m: &Metrics,
    rect: Rect,
    gutter_w: f32,
    total_lines: usize,
    theme: &Theme,
    spans: Option<&[Span]>,
) {
    let t_left = text_left(rect, gutter_w);
    let first = row_at(rect, m, state.scroll_y, rect.top()).min(total_lines - 1);
    let last = row_at(rect, m, state.scroll_y, rect.bottom()).min(total_lines - 1);

    for row in first..=last {
        let galley = line_galley(ctx, state, buffer, m, theme, row, spans);
        let pos = Pos2::new(
            t_left - state.scroll_x,
            rect.top() + row as f32 * m.row_height - state.scroll_y,
        );
        painter.galley(pos, galley, theme.fg);

        // gutter line number
        painter.text(
            Pos2::new(rect.left() + LEFT_PAD - state.scroll_x, pos.y),
            Align2::RIGHT_TOP,
            &(row + 1).to_string(),
            m.font_id.clone(),
            theme.muted,
        );
    }
}

fn paint_selection(
    state: &EditorState,
    buffer: &Buffer,
    painter: &egui::Painter,
    m: &Metrics,
    rect: Rect,
    gutter_w: f32,
    total_lines: usize,
    theme: &Theme,
) {
    if !state.cursor.is_selection() {
        return;
    }
    let (a, b) = state.cursor.range();
    let (start_line, start_col) = buffer.line_col(a);
    let (end_line, end_col) = buffer.line_col(b);
    let t_left = text_left(rect, gutter_w);
    let sel = Color32::from_rgba_unmultiplied(theme.accent.r(), theme.accent.g(), theme.accent.b(), 36);

    for line in start_line..=end_line.min(total_lines - 1) {
        let col_a = if line == start_line { start_col } else { 0 };
        let col_b = if line == end_line { end_col } else { buffer.line_len(line) };
        if col_b == col_a {
            continue;
        }
        let x0 = t_left + col_a as f32 * m.char_width - state.scroll_x;
        let x1 = t_left + col_b as f32 * m.char_width - state.scroll_x;
        let y = rect.top() + line as f32 * m.row_height - state.scroll_y;
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + m.row_height)),
            0.0,
            sel,
        );
    }
}

fn paint_cursor(
    state: &EditorState,
    buffer: &Buffer,
    painter: &egui::Painter,
    m: &Metrics,
    rect: Rect,
    gutter_w: f32,
    total_lines: usize,
    theme: &Theme,
) {
    // Static caret: always visible, never blinks.
    let (line, col) = buffer.line_col(state.cursor.head);
    if line > total_lines - 1 {
        return;
    }
    let x = text_left(rect, gutter_w) + col as f32 * m.char_width - state.scroll_x;
    let y = rect.top() + line as f32 * m.row_height - state.scroll_y;
    if y < rect.top() - m.row_height || y > rect.bottom() {
        return;
    }
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(x, y), Vec2::new(2.0, m.row_height)),
        0.0,
        theme.accent,
    );
}
