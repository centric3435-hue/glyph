//! The editor widget: custom-painted text with a real cursor, selection,
//! scrolling and keyboard handling. Only visible lines are laid out.

use eframe::egui::{self, Align2, Color32, Event, FontId, Key, Modifiers, Pos2, Rect, Sense, Vec2};
use glyph_core::buffer::{self, Buffer};
use glyph_core::cursor::Cursor;
use glyph_core::highlight::Span;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::theme::Theme;

const LEFT_PAD: f32 = 22.0;
const GUTTER_GAP: f32 = 16.0;
const RIGHT_PAD: f32 = 48.0;
const TOP_PAD: f32 = 10.0;

/// Wrap layout is deliberately bounded: prose stays instant, and a giant
/// generated file falls back to horizontal scrolling rather than freezing.
const WRAP_MAX_LINES: usize = 5_000;
const WRAP_MAX_CHARS: usize = 1_000_000;

/// One visual row. A logical line can own one or more of these.
#[derive(Clone, Copy, Debug)]
struct VisualRow {
    line: usize,
    /// Char columns within the logical line, [start, end).
    start: usize,
    end: usize,
}

/// What changed this frame. The app uses this to debounce background parsing.
#[derive(Clone, Copy, Debug)]
pub struct EditRecord {
    pub start: usize,
    pub removed: usize,
    pub inserted: usize,
    /// Inserted text contains a newline (can't inherit a single-line span).
    pub multiline: bool,
}

pub type EditLog = Vec<EditRecord>;

/// A search match drawn under the text while a find/replace overlay is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindMarker {
    /// Char offset of the match.
    pub start: usize,
    /// Match length in chars (always within one line).
    pub len: usize,
    /// The match the caret is on — drawn stronger.
    pub current: bool,
}

#[derive(Clone)]
pub struct Metrics {
    pub font_id: FontId,
    pub row_height: f32,
    pub char_width: f32,
}

/// Everything needed to map document coordinates to screen pixels.
/// Recorded every frame; tests use it to aim synthetic clicks.
#[cfg(test)]
#[derive(Clone, Copy)]
pub struct Layout {
    pub rect: Rect,
    pub m: RowMetrics,
    pub gutter_w: f32,
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub struct RowMetrics {
    pub row_height: f32,
    pub char_width: f32,
}

pub struct EditorState {
    pub cursor: Cursor,
    /// Additional carets/selections for multi-cursor editing.
    pub(crate) extra_cursors: Vec<Cursor>,
    /// Column the caret keeps when moving vertically.
    goal_col: Option<usize>,
    scroll_y: f32,
    /// Where the wheel wants scroll_y to be; scroll_y eases toward it.
    scroll_target_y: f32,
    scroll_x: f32,
    dragging: bool,
    /// Longest line seen so far, for the horizontal scroll range. Grows as
    /// visible/edited lines reveal more width; no full-file scan on startup.
    max_line_chars: usize,
    last_viewport: Vec2,
    /// Number of buffer undo entries produced by the last logical edit.
    /// Multi-cursor typing produces one entry per caret; Ctrl+Z consumes them
    /// as a single user-visible change.
    undo_batch: usize,
    redo_batch: usize,
    /// Soft-wrap preference for this buffer (default on for prose).
    pub(crate) word_wrap: bool,
    /// Automatically close HTML/XML/JSX tags.
    pub(crate) auto_close_tags: bool,
    /// Automatically pair brackets and quotes.
    pub(crate) auto_pairs: bool,
    wrap_active: bool,
    wrap_cols: usize,
    wrap_revision: u64,
    visual_rows: Vec<VisualRow>,
    /// Prefix map: logical line -> first visual row, length line_count + 1.
    line_first_row: Vec<usize>,
    /// Line index -> laid out galley; cleared on any edit or new spans.
    galleys: HashMap<usize, Arc<egui::Galley>>,
    /// Set when the caret moved; consumed to scroll it into view.
    reveal_cursor: bool,
    /// Geometry of the last frame (tests aim clicks with this).
    #[cfg(test)]
    last_layout: Option<Layout>,
    /// Recent input events, dumped to the debug log when the caret
    /// misbehaves (see `glyph_dbg_log`).
    event_ring: VecDeque<String>,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            cursor: Cursor::collapsed(0),
            extra_cursors: Vec::new(),
            goal_col: None,
            scroll_y: 0.0,
            scroll_target_y: 0.0,
            scroll_x: 0.0,
            dragging: false,
            max_line_chars: 0,
            last_viewport: Vec2::ZERO,
            undo_batch: 1,
            redo_batch: 1,
            word_wrap: false,
            auto_close_tags: true,
            auto_pairs: true,
            wrap_active: false,
            wrap_cols: 0,
            wrap_revision: u64::MAX,
            visual_rows: Vec::new(),
            line_first_row: Vec::new(),
            galleys: HashMap::new(),
            reveal_cursor: false,
            event_ring: VecDeque::with_capacity(40),
            #[cfg(test)]
            last_layout: None,
        }
    }
}

impl EditorState {
    pub(crate) fn cursor_head(&self) -> usize {
        self.cursor.head
    }

    pub(crate) fn cursor_count(&self) -> usize {
        1 + self.extra_cursors.len()
    }

    pub(crate) fn clear_extra_cursors(&mut self) {
        if !self.extra_cursors.is_empty() {
            self.extra_cursors.clear();
            self.galleys.clear();
            self.reveal_cursor = true;
        }
    }

    #[cfg(test)]
    pub(crate) fn max_line_chars_for_test(&self) -> usize {
        self.max_line_chars
    }

    #[cfg(test)]
    pub(crate) fn scroll_x_for_test(&self) -> f32 {
        self.scroll_x
    }

    pub(crate) fn set_word_wrap(&mut self, on: bool) {
        if self.word_wrap != on {
            self.word_wrap = on;
            self.wrap_active = false;
            self.wrap_revision = u64::MAX;
            self.visual_rows.clear();
            self.line_first_row.clear();
            self.galleys.clear();
            self.reveal_cursor = true;
        }
    }

    pub(crate) fn word_wrap_enabled(&self) -> bool {
        self.word_wrap
    }

    pub(crate) fn set_auto_close_tags(&mut self, on: bool) {
        self.auto_close_tags = on;
    }

    pub(crate) fn set_auto_pairs(&mut self, on: bool) {
        self.auto_pairs = on;
    }

    #[cfg(test)]
    pub(crate) fn wrap_rows_for_test(&self) -> usize {
        self.visual_rows.len()
    }

    /// Jump the caret to a char offset (goto-line, search results).
    pub(crate) fn goto_char(&mut self, char_idx: usize) {
        self.cursor = Cursor::collapsed(char_idx);
        self.goal_col = None;
        self.reveal_cursor = true;
    }

    /// Select a char range (e.g. the current search match).
    pub(crate) fn select_range(&mut self, anchor: usize, head: usize) {
        self.cursor = Cursor { anchor, head };
        self.goal_col = None;
        self.reveal_cursor = true;
    }

    /// Screen position of a document (line, col), same math the painter uses.
    /// Aims mid-row so clicks never land on a row boundary.
    #[cfg(test)]
    pub(crate) fn screen_pos(&self, line: usize, col: usize) -> Option<Pos2> {
        let l = self.last_layout?;
        let x = text_left(l.rect, l.gutter_w) + col as f32 * l.m.char_width - self.scroll_x;
        let y = l.rect.top() + TOP_PAD + line as f32 * l.m.row_height + l.m.row_height * 0.5
            - self.scroll_y;
        Some(Pos2::new(x, y))
    }

    /// Click at this screen position lands on document (line, col).
    #[cfg(test)]
    pub(crate) fn doc_pos_of(&self, line: usize, col: usize) -> Option<Pos2> {
        self.screen_pos(line, col)
    }
}

pub fn metrics(ui: &egui::Ui, font_id: &FontId) -> Metrics {
    ui.fonts_mut(|f| Metrics {
        font_id: font_id.clone(),
        // A touch more air than the raw row height: breathing room is what
        // makes code feel calm rather than densified.
        row_height: f.row_height(font_id) * 1.26,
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
    (((y - rect.top() - TOP_PAD) + scroll_y) / m.row_height)
        .max(0.0)
        .floor() as usize
}

fn col_at(m: &Metrics, text_left: f32, scroll_x: f32, x: f32) -> usize {
    (((x - text_left) + scroll_x) / m.char_width)
        .max(0.0)
        .round() as usize
}

// ---- the widget --------------------------------------------------------------

pub fn show(
    state: &mut EditorState,
    buffer: &mut Buffer,
    ui: &mut egui::Ui,
    theme: &Theme,
    spans: &mut Option<Arc<Vec<Span>>>,
    interactive: bool,
    find_markers: &[FindMarker],
) -> Interaction {
    let full_viewport = ui.available_size();
    let font_id = theme.font_id();
    let m = metrics(ui, &font_id);
    let total_lines = buffer.line_count().max(1); // empty buffer renders as one line
    let gutter_w = gutter_width(&m, total_lines);
    let text_width = (full_viewport.x - LEFT_PAD - gutter_w - RIGHT_PAD).max(1.0);
    ensure_wrap_layout(state, buffer, &m, text_width);
    let total_visual = visual_count(state, buffer);
    let mut content_rows = total_visual;

    let mut max_scroll_x = if state.wrap_active {
        0.0
    } else {
        max_scroll_x_for(state, &m, text_width)
    };
    let show_scrollbar = !state.wrap_active && max_scroll_x > 0.5 && full_viewport.y > 18.0;
    let viewport = if show_scrollbar {
        full_viewport - Vec2::new(0.0, 4.0)
    } else {
        full_viewport
    };
    let (rect, response) = ui.allocate_exact_size(viewport, Sense::click_and_drag());
    let t_left = text_left(rect, gutter_w);

    if state.last_viewport != viewport {
        if state.last_viewport != Vec2::ZERO {
            // A resize can push the caret (and the line you were reading)
            // outside the new viewport. Re-fit both axes.
            state.reveal_cursor = true;
        }
        state.last_viewport = viewport;
    }

    #[cfg(test)]
    {
        state.last_layout = Some(Layout {
            rect,
            m: RowMetrics {
                row_height: m.row_height,
                char_width: m.char_width,
            },
            gutter_w,
        });
    }

    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(300)); // heartbeat: async highlight results
    let mut edits = EditLog::new();
    let prev_head = state.cursor.head;
    let prev_scroll_y = state.scroll_y;
    let events: Vec<Event> = if interactive {
        ui.input(|i| i.events.clone())
    } else {
        Vec::new()
    };
    for event in &events {
        let desc = match event {
            Event::Text(t) => format!("Text({t:?})"),
            Event::Key {
                key,
                pressed,
                modifiers,
                ..
            } => format!(
                "Key {:?} {} ctrl={} shift={}",
                key,
                if *pressed { "down" } else { "up" },
                modifiers.ctrl,
                modifiers.shift
            ),
            Event::Paste(t) => format!("Paste({} chars)", t.chars().count()),
            Event::PointerButton { pos, pressed, .. } => {
                format!("Click({pos:?} {pressed})")
            }
            Event::MouseWheel { delta, .. } => format!("Wheel({delta:?})"),
            Event::Ime(_) => "Ime".to_string(),
            _ => format!("{event:?}"),
        };
        state.event_ring.push_back(desc);
        if state.event_ring.len() > 30 {
            state.event_ring.pop_front();
        }
    }

    for event in events {
        match event {
            Event::Text(text) => {
                let mods = ui.input(|i| i.modifiers);
                if mods.ctrl || mods.alt || mods.mac_cmd {
                    continue; // shortcuts like Ctrl+S must not type "s"
                }
                if !text.is_empty() {
                    insert_typed(state, buffer, &text, &mut edits, spans);
                }
            }
            Event::Paste(text) => insert_text(state, buffer, &text, &mut edits, spans),
            Event::Copy => {
                if state.cursor.is_selection() {
                    ui.ctx().copy_text(state.cursor.selected_text(buffer));
                }
            }
            Event::Cut => {
                if state.cursor.is_selection() {
                    ui.ctx().copy_text(state.cursor.selected_text(buffer));
                    delete_selection(state, buffer, &mut edits, spans);
                }
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                handle_key(
                    state, buffer, key, modifiers, &m, viewport.y, &mut edits, spans,
                );
            }
            Event::MouseWheel {
                delta, modifiers, ..
            } => {
                if !response.hovered() {
                    continue;
                }
                let content_h = content_rows as f32 * m.row_height;
                let max_scroll_y = (content_h - viewport.y).max(0.0);
                if modifiers.shift {
                    state.scroll_x =
                        (state.scroll_x - delta.y * m.row_height).clamp(0.0, max_scroll_x);
                } else {
                    state.scroll_target_y =
                        (state.scroll_target_y - delta.y * m.row_height).clamp(0.0, max_scroll_y);
                    if delta.x != 0.0 {
                        state.scroll_x =
                            (state.scroll_x - delta.x * m.row_height).clamp(0.0, max_scroll_x);
                    }
                }
            }
            _ => {}
        }
    }

    // Edits may have changed wrapping; rebuild before clamping scroll.
    ensure_wrap_layout(state, buffer, &m, text_width);
    content_rows = visual_count(state, buffer);

    // Smooth vertical scrolling: ease the actual offset toward the target.
    {
        let content_h = content_rows as f32 * m.row_height;
        let max_scroll_y = (content_h - viewport.y).max(0.0);
        state.scroll_target_y = state.scroll_target_y.clamp(0.0, max_scroll_y);
        let diff = state.scroll_target_y - state.scroll_y;
        if diff.abs() > 0.5 {
            state.scroll_y += diff * 0.22;
            ui.ctx().request_repaint();
        } else {
            state.scroll_y = state.scroll_target_y;
        }
    }

    // Edits may have changed the longest line; keep the horizontal range
    // honest without scanning the whole file every frame.
    let (caret_line, _) = buffer.line_col(state.cursor.head);
    state.max_line_chars = state.max_line_chars.max(buffer.line_len(caret_line));
    max_scroll_x = max_scroll_x_for(state, &m, text_width);
    state.scroll_x = state.scroll_x.clamp(0.0, max_scroll_x);

    // ---- mouse -------------------------------------------------------------
    if interactive && response.clicked() {
        let pos = response.interact_pointer_pos().unwrap_or(rect.min);
        let visual_row = row_at(rect, &m, state.scroll_y, pos.y).min(content_rows - 1);
        let column = col_at(&m, t_left, state.scroll_x, pos.x);
        let target = if state.wrap_active {
            char_for_visual(state, buffer, visual_row, column)
        } else {
            buffer.char_of(visual_row, column)
        };
        state.extra_cursors.clear();
        if response.triple_clicked() {
            let line = buffer.line_col(target).0;
            let start = buffer.line_start_char(line);
            let end = buffer.line_end_char(line);
            state.cursor = if end > start {
                Cursor {
                    anchor: start,
                    head: end,
                }
            } else {
                Cursor::collapsed(start)
            };
        } else if response.double_clicked() {
            if let Some((start, end)) = word_range_at(buffer, target) {
                state.cursor = Cursor {
                    anchor: start,
                    head: end,
                };
            } else if buffer
                .char_at(target)
                .is_some_and(|ch| !ch.is_whitespace() && ch != '\n')
            {
                state.cursor = Cursor {
                    anchor: target,
                    head: target + 1,
                };
            } else {
                state.cursor = Cursor::collapsed(target);
            }
        } else {
            state.cursor = Cursor::collapsed(target);
        }
        state.goal_col = None;
        state.dragging = true;
        state.reveal_cursor = true;
    }
    if interactive && response.dragged() && state.dragging {
        if let Some(pos) = response.interact_pointer_pos() {
            let visual_row = row_at(rect, &m, state.scroll_y, pos.y).min(content_rows - 1);
            let column = col_at(&m, t_left, state.scroll_x, pos.x);
            let target = if state.wrap_active {
                char_for_visual(state, buffer, visual_row, column)
            } else {
                buffer.char_of(visual_row, column)
            };
            state.cursor.head = target;
            state.reveal_cursor = true;
        }
    }
    if interactive && response.drag_stopped() {
        state.dragging = false;
    }

    // Clamp the caret in case the buffer shrank under it (open/undo).
    let len = buffer.len_chars();
    state.cursor.anchor = state.cursor.anchor.min(len);
    state.cursor.head = state.cursor.head.min(len);

    // Caret anomaly watch: teleport-to-start reports the recent event ring
    // to a log file (release builds have no console to print to).
    if state.cursor.head == 0 && prev_head > 0 {
        glyph_dbg_log(&format!(
            "caret jumped to 0 (was {prev_head}) edits={edits:?}\n  events: {:?}",
            state.event_ring
        ));
    }
    if (state.scroll_y - prev_scroll_y).abs() > 5.0 * m.row_height {
        glyph_dbg_log(&format!(
            "scroll jumped {:.0} -> {:.0} (head {}, {:?})\n  events: {:?}",
            prev_scroll_y,
            state.scroll_y,
            state.cursor.head,
            buffer.line_col(state.cursor.head),
            state.event_ring
        ));
    }

    reveal_cursor(state, buffer, &m, viewport, text_width, max_scroll_x);

    // Input above may have removed or added lines. Don't paint using the
    // pre-edit count: deleting a large selection could otherwise request
    // rows which no longer exist in the rope during this same frame.
    let paint_line_count = buffer.line_count().max(1);
    let paint_gutter_w = gutter_width(&m, paint_line_count);

    // ---- paint -------------------------------------------------------------
    let painter = ui.painter_at(rect);
    paint_current_line(state, buffer, &painter, &m, rect, paint_line_count, theme);
    paint_selection(
        state,
        buffer,
        &painter,
        &m,
        rect,
        paint_gutter_w,
        paint_line_count,
        theme,
    );
    paint_find_markers(
        state,
        buffer,
        &painter,
        &m,
        rect,
        paint_gutter_w,
        paint_line_count,
        theme,
        find_markers,
    );
    paint_text(
        ui.ctx(),
        state,
        buffer,
        &painter,
        &m,
        rect,
        paint_gutter_w,
        paint_line_count,
        theme,
        spans.as_deref().map(|v| v.as_slice()),
    );
    paint_cursor(
        state,
        buffer,
        &painter,
        &m,
        rect,
        paint_gutter_w,
        paint_line_count,
        theme,
    );

    if show_scrollbar {
        let (bar_rect, bar_response) =
            ui.allocate_exact_size(Vec2::new(viewport.x, 4.0), Sense::click_and_drag());
        let bar_painter = ui.painter_at(bar_rect);
        let track = egui::Rect::from_min_max(
            egui::pos2(t_left, bar_rect.top() + 1.0),
            egui::pos2(rect.right() - RIGHT_PAD, bar_rect.bottom() - 1.0),
        );
        if bar_response.hovered() || bar_response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if max_scroll_x > 0.0 {
            if bar_response.dragged() {
                let delta = bar_response.drag_delta().x / track.width().max(1.0) * max_scroll_x;
                state.scroll_x = (state.scroll_x + delta).clamp(0.0, max_scroll_x);
            } else if bar_response.clicked() {
                if let Some(pos) = bar_response.interact_pointer_pos() {
                    let ratio = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                    state.scroll_x = ratio * max_scroll_x;
                }
            }

            bar_painter.rect_filled(
                track,
                0.0,
                Color32::from_rgba_unmultiplied(
                    theme.hairline.r(),
                    theme.hairline.g(),
                    theme.hairline.b(),
                    150,
                ),
            );
            let visible = (text_width / (text_width + max_scroll_x)).clamp(0.03, 1.0);
            let thumb_w = (track.width() * visible).max(28.0).min(track.width());
            let progress = (state.scroll_x / max_scroll_x).clamp(0.0, 1.0);
            let thumb_x = track.left() + (track.width() - thumb_w) * progress;
            let thumb = egui::Rect::from_min_max(
                egui::pos2(thumb_x, bar_rect.top()),
                egui::pos2(thumb_x + thumb_w, bar_rect.bottom()),
            );
            bar_painter.rect_filled(
                thumb,
                1.0,
                if bar_response.hovered() || bar_response.dragged() {
                    theme.accent
                } else {
                    theme.muted
                },
            );
        }
    }

    let _ = !edits.is_empty();
    Interaction {
        edits,
        clicked: response.clicked() || response.drag_started(),
    }
}

pub struct Interaction {
    pub edits: EditLog,
    pub clicked: bool,
}

/// Append-only debug log — catches caret anomalies in release builds where
/// there is no console. Cheap: only written when something odd happens.
fn glyph_dbg_log(message: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("glyph-debug.log");
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let _ = writeln!(file, "[{ts}] {message}");
}

/// Call when a fresh set of highlight spans arrives.
pub fn clear_galleys(state: &mut EditorState) {
    state.galleys.clear();
}

fn max_scroll_x_for(state: &EditorState, m: &Metrics, text_width: f32) -> f32 {
    (state.max_line_chars as f32 * m.char_width - text_width).max(0.0)
}

fn visual_count(state: &EditorState, buffer: &Buffer) -> usize {
    if state.wrap_active {
        state.visual_rows.len().max(1)
    } else {
        buffer.line_count().max(1)
    }
}

fn ensure_wrap_layout(state: &mut EditorState, buffer: &Buffer, m: &Metrics, text_width: f32) {
    if !state.word_wrap {
        state.wrap_active = false;
        state.visual_rows.clear();
        state.line_first_row.clear();
        return;
    }
    let total_chars = buffer.len_chars();
    if total_chars > WRAP_MAX_CHARS || buffer.line_count().max(1) > WRAP_MAX_LINES {
        state.wrap_active = false;
        state.visual_rows.clear();
        state.line_first_row.clear();
        return;
    }
    let cols = ((text_width / m.char_width).floor() as usize).max(8);
    if state.wrap_active && state.wrap_cols == cols && state.wrap_revision == buffer.revision() {
        return;
    }

    let lines = buffer.line_count().max(1);
    let mut rows: Vec<VisualRow> = Vec::with_capacity(lines);
    let mut first = Vec::with_capacity(lines + 1);
    for line in 0..lines {
        first.push(rows.len());
        let text = buffer.line(line);
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            rows.push(VisualRow {
                line,
                start: 0,
                end: 0,
            });
            continue;
        }
        let mut start = 0usize;
        while start < chars.len() {
            let target = (start + cols).min(chars.len());
            if target >= chars.len() {
                rows.push(VisualRow {
                    line,
                    start,
                    end: chars.len(),
                });
                break;
            }
            let end = chars[start..target]
                .iter()
                .rposition(|ch| ch.is_whitespace())
                .map(|offset| start + offset + 1)
                .filter(|end| *end > start)
                .unwrap_or(target);
            rows.push(VisualRow { line, start, end });
            start = end;
        }
    }
    first.push(rows.len());
    state.visual_rows = rows;
    state.line_first_row = first;
    state.wrap_cols = cols;
    state.wrap_revision = buffer.revision();
    state.wrap_active = true;
}

/// (visual row, column within that visual row) for a char offset.
fn visual_for_char(state: &EditorState, buffer: &Buffer, char_idx: usize) -> (usize, usize) {
    if !state.wrap_active {
        let (line, col) = buffer.line_col(char_idx);
        return (line, col);
    }
    let (line, col) = buffer.line_col(char_idx);
    let line = line.min(state.line_first_row.len().saturating_sub(2));
    let first = state.line_first_row[line];
    let last = state.line_first_row[line + 1].saturating_sub(1);
    for index in first..=last {
        let row = state.visual_rows[index];
        // A caret exactly on a wrap boundary belongs to the start of the next
        // row, not the trailing edge of the previous one. This keeps paging
        // and selection endpoints from visibly snapping backwards.
        if col < row.end || index == last {
            return (index, col.saturating_sub(row.start));
        }
    }
    (first, 0)
}

fn char_for_visual(state: &EditorState, buffer: &Buffer, visual: usize, column: usize) -> usize {
    let Some(row) = state.visual_rows.get(visual).copied() else {
        return buffer.len_chars();
    };
    let col = (row.start + column).min(row.end);
    buffer.char_of(row.line, col)
}

fn reveal_cursor(
    state: &mut EditorState,
    buffer: &Buffer,
    m: &Metrics,
    viewport: Vec2,
    text_width: f32,
    max_scroll_x: f32,
) {
    if !state.reveal_cursor {
        return;
    }
    state.reveal_cursor = false;
    if state.wrap_active {
        let (visual_row, _) = visual_for_char(state, buffer, state.cursor.head);
        let y_top = visual_row as f32 * m.row_height;
        let y_bottom = y_top + m.row_height;
        let total = visual_count(state, buffer);
        let max_scroll_y = (total as f32 * m.row_height - viewport.y).max(0.0);
        if y_top < state.scroll_y {
            state.scroll_y = y_top;
        } else if y_bottom > state.scroll_y + viewport.y {
            state.scroll_y = (y_bottom - viewport.y).min(max_scroll_y);
        }
        state.scroll_y = state.scroll_y.clamp(0.0, max_scroll_y);
        state.scroll_target_y = state.scroll_y;
        state.scroll_x = 0.0;
        return;
    }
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
    state.scroll_target_y = state.scroll_y;

    let x = col as f32 * m.char_width;
    if x < state.scroll_x {
        state.scroll_x = x;
    } else if x > state.scroll_x + text_width {
        state.scroll_x = x - text_width;
    }
    state.scroll_x = state.scroll_x.clamp(0.0, max_scroll_x);
}

// ---- editing helpers -----------------------------------------------------------

/// Preserve the current line's indentation on Enter, adding one level after a
/// block opener (`{`, `(`, `[`, Python's `:`).
fn auto_indent(buffer: &Buffer, caret: usize) -> String {
    let (line, _) = buffer.line_col(caret);
    let start = buffer.line_start_char(line);
    let before = buffer.slice(start, caret);
    let leading: String = before
        .chars()
        .take_while(|ch| *ch == ' ' || *ch == '\t')
        .collect();
    let trimmed = before.trim_end();
    if trimmed.trim_start().starts_with('#') {
        return leading;
    }
    let opens_block = trimmed.ends_with('{')
        || trimmed.ends_with('(')
        || trimmed.ends_with('[')
        || trimmed.ends_with(':');
    if opens_block {
        let unit = if leading.contains('\t') { "\t" } else { "    " };
        format!("{leading}{unit}")
    } else {
        leading
    }
}

/// Soft tabs: advance to the next 4-column stop.
fn tab_stop_width(buffer: &Buffer, caret: usize) -> usize {
    let (_, column) = buffer.line_col(caret);
    4 - (column % 4)
}

/// Shift+Tab: remove up to one indent unit from the current line.
fn unindent_line(
    state: &mut EditorState,
    buffer: &mut Buffer,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    let (line, _) = buffer.line_col(state.cursor.head);
    let start = buffer.line_start_char(line);
    let end = buffer.line_end_char(line);
    let mut removed = 0usize;
    while removed < 4 {
        match buffer.char_at(start + removed) {
            Some(' ') => removed += 1,
            Some('\t') => {
                removed += 1;
                break;
            }
            _ => break,
        }
    }
    if removed == 0 || start + removed > end {
        return;
    }
    let _new_group = buffer.edit(start, start + removed, "");
    let record = EditRecord {
        start,
        removed,
        inserted: 0,
        multiline: false,
    };
    transform_spans(spans, &record);
    edits.push(record);
    let adjust = |value: usize| {
        if value <= start {
            value
        } else if value < start + removed {
            start
        } else {
            value - removed
        }
    };
    state.cursor.anchor = adjust(state.cursor.anchor);
    state.cursor.head = adjust(state.cursor.head);
    state.galleys.clear();
    state.goal_col = None;
    state.reveal_cursor = true;
}

/// Delete a char range as one undoable edit (word deletion shortcuts).
fn delete_span(
    state: &mut EditorState,
    buffer: &mut Buffer,
    start: usize,
    end: usize,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    let start = start.min(buffer.len_chars());
    let end = end.min(buffer.len_chars()).max(start);
    if start == end {
        return;
    }
    let multiline = buffer.slice(start, end).contains('\n');
    let _new_group = buffer.edit(start, end, "");
    let record = EditRecord {
        start,
        removed: end - start,
        inserted: 0,
        multiline,
    };
    transform_spans(spans, &record);
    edits.push(record);
    state.cursor = Cursor::collapsed(start);
    state.galleys.clear();
    state.goal_col = None;
    state.reveal_cursor = true;
}

fn matching_close(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        _ => None,
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn tag_name_from_segment(segment: &[char]) -> Option<String> {
    if segment.first() != Some(&'<') || segment.get(1) == Some(&'/') {
        return None;
    }
    let mut index = 1;
    let name_start = index;
    while segment
        .get(index)
        .is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | ':' | '-' | '.'))
    {
        index += 1;
    }
    if index == name_start {
        return None; // doctype, comment, `<>` fragment
    }
    let name: String = segment[name_start..index].iter().collect();
    if !name
        .chars()
        .next()
        .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
    {
        return None;
    }
    Some(name)
}

fn web_document(buffer: &Buffer) -> bool {
    buffer
        .path()
        .and_then(|path| path.extension())
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "html" | "htm" | "xml" | "svg" | "jsx" | "tsx"
            )
        })
}

/// Insert a soft newline after `<tag>|</tag>` so the pair becomes three
/// indented lines. Returns the inserted text and the caret's offset into it.
fn empty_tag_expansion(buffer: &Buffer, caret: usize) -> Option<(String, usize)> {
    if !web_document(buffer) {
        return None;
    }
    let (line, _) = buffer.line_col(caret);
    let line_start = buffer.line_start_char(line);
    let line_end = buffer.line_end_char(line);
    let before = buffer.slice(line_start, caret);
    let after = buffer.slice(caret, line_end);
    let trimmed = before.trim_end();
    if !trimmed.ends_with('>') {
        return None;
    }
    let open = trimmed.rfind('<')?;
    let segment: Vec<char> = trimmed[open..].chars().collect();
    let tag = tag_name_from_segment(&segment)?;
    if !after.starts_with(&format!("</{tag}>")) {
        return None;
    }
    let indent: String = before
        .chars()
        .take_while(|ch| *ch == ' ' || *ch == '\t')
        .collect();
    let text = format!("\n{indent}    \n{indent}");
    let caret_offset = 1 + indent.chars().count() + 4;
    Some((text, caret_offset))
}

/// If the caret is at the end of an opening tag in a web document, return its
/// name so typing `>` can insert the matching closing tag.
fn closing_tag_for_caret(buffer: &Buffer, caret: usize) -> Option<String> {
    let extension = buffer.path()?.extension()?.to_str()?.to_ascii_lowercase();
    let web = matches!(
        extension.as_str(),
        "html" | "htm" | "xml" | "svg" | "jsx" | "tsx"
    );
    if !web {
        return None;
    }
    let (line, _) = buffer.line_col(caret);
    let start = buffer.line_start_char(line);
    let before = buffer.slice(start, caret);
    let chars: Vec<char> = before.chars().collect();
    let open = chars.iter().rposition(|ch| *ch == '<')?;
    let segment = &chars[open..];
    if segment.contains(&'>') {
        return None;
    }
    // A `>` inside an unterminated attribute value is text, not the tag end.
    let mut quote = None;
    for ch in segment.iter().skip(1) {
        match quote {
            Some(open_quote) if *ch == open_quote => quote = None,
            Some(_) => {}
            None if *ch == '"' || *ch == '\'' => quote = Some(*ch),
            None => {}
        }
    }
    if quote.is_some() {
        return None;
    }
    let name = tag_name_from_segment(segment)?;
    if segment.last() == Some(&'/') {
        return None; // self-closing
    }
    let html = matches!(extension.as_str(), "html" | "htm");
    let void = matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    );
    if html && void {
        return None;
    }
    Some(name)
}

/// Typing path with the small conveniences expected of a code editor:
/// bracket/quote pairs and stepping over an existing closing character.
fn insert_typed(
    state: &mut EditorState,
    buffer: &mut Buffer,
    text: &str,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    if !state.extra_cursors.is_empty() {
        insert_text(state, buffer, text, edits, spans);
        return;
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() == 1 {
        let ch = chars[0];
        if ch == '>' && state.auto_close_tags && !state.cursor.is_selection() {
            if let Some(tag) = closing_tag_for_caret(buffer, state.cursor.head) {
                let caret = state.cursor.head;
                insert_text(state, buffer, &format!("></{tag}>"), edits, spans);
                state.cursor = Cursor::collapsed(caret + 1);
                state.goal_col = None;
                state.galleys.clear();
                state.reveal_cursor = true;
                return;
            }
        }
        if state.auto_pairs {
            if let Some(close) = matching_close(ch) {
                // Apostrophes inside words are apostrophes, not quote pairs.
                if ch == '\''
                    && state.cursor.head > 0
                    && buffer
                        .char_at(state.cursor.head - 1)
                        .is_some_and(is_word_char)
                {
                    insert_text(state, buffer, text, edits, spans);
                    return;
                }
                if state.cursor.is_selection() {
                    let (a, b) = state.cursor.range();
                    let selected = buffer.slice(a, b);
                    let selected_len = selected.chars().count();
                    insert_text(
                        state,
                        buffer,
                        &format!("{ch}{selected}{close}"),
                        edits,
                        spans,
                    );
                    state.cursor = Cursor {
                        anchor: a + 1,
                        head: a + 1 + selected_len,
                    };
                    state.galleys.clear();
                    state.reveal_cursor = true;
                    return;
                }
                insert_text(state, buffer, &format!("{ch}{close}"), edits, spans);
                state.cursor = Cursor::collapsed(state.cursor.head.saturating_sub(1));
                state.galleys.clear();
                state.reveal_cursor = true;
                return;
            }
            if matches!(ch, ')' | ']' | '}' | '"' | '\'' | '`')
                && !state.cursor.is_selection()
                && buffer.char_at(state.cursor.head) == Some(ch)
            {
                state.cursor = Cursor::collapsed(state.cursor.head + 1);
                state.goal_col = None;
                state.galleys.clear();
                state.reveal_cursor = true;
                return;
            }
        }
    }
    insert_text(state, buffer, text, edits, spans);
}

fn unique_cursor_ranges(state: &EditorState) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = std::iter::once(state.cursor)
        .chain(state.extra_cursors.iter().copied())
        .map(|cursor| cursor.range())
        .collect();
    ranges.sort_unstable();
    let mut unique: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if unique.last().is_some_and(|(_, end)| range.0 < *end) {
            continue;
        }
        unique.push(range);
    }
    unique
}

fn set_collapsed_cursors(state: &mut EditorState, mut positions: Vec<usize>) {
    positions.sort_unstable();
    positions.dedup();
    if positions.is_empty() {
        return;
    }
    state.cursor = Cursor::collapsed(positions[0]);
    state.extra_cursors = positions[1..]
        .iter()
        .map(|position| Cursor::collapsed(*position))
        .collect();
    state.goal_col = None;
    state.galleys.clear();
    state.reveal_cursor = true;
}

fn edit_all_cursors(
    state: &mut EditorState,
    buffer: &mut Buffer,
    text: &str,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    let ranges = unique_cursor_ranges(state);
    let inserted = text.chars().count();
    let mut delta = 0isize;
    let mut positions = Vec::with_capacity(ranges.len());
    for (start, end) in &ranges {
        positions.push((*start as isize + delta) as usize + inserted);
        delta += inserted as isize - (*end - *start) as isize;
    }
    for (start, end) in ranges.iter().rev() {
        apply_edit_record(buffer, *start, end - start, text, edits, spans);
    }
    state.undo_batch = ranges.len().max(1);
    state.redo_batch = 1;
    set_collapsed_cursors(state, positions);
}

fn delete_all_cursors(
    state: &mut EditorState,
    buffer: &mut Buffer,
    backspace: bool,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    let len = buffer.len_chars();
    let mut ranges: Vec<(usize, usize)> = std::iter::once(state.cursor)
        .chain(state.extra_cursors.iter().copied())
        .filter_map(|cursor| {
            let (a, b) = cursor.range();
            if b > a {
                Some((a, b))
            } else if backspace && b > 0 {
                Some((b - 1, b))
            } else if !backspace && b < len {
                Some((b, b + 1))
            } else {
                None
            }
        })
        .collect();
    ranges.sort_unstable();
    let mut unique: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if unique.last().is_some_and(|(_, end)| range.0 < *end) {
            continue;
        }
        unique.push(range);
    }
    let mut delta = 0isize;
    let mut positions = Vec::with_capacity(unique.len());
    for (start, end) in &unique {
        positions.push((*start as isize + delta).max(0) as usize);
        delta -= (*end - *start) as isize;
    }
    for (start, end) in unique.iter().rev() {
        apply_edit_record(buffer, *start, end - start, "", edits, spans);
    }
    state.undo_batch = unique.len().max(1);
    state.redo_batch = 1;
    set_collapsed_cursors(state, positions);
}

fn insert_text(
    state: &mut EditorState,
    buffer: &mut Buffer,
    text: &str,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    if !state.extra_cursors.is_empty() {
        edit_all_cursors(state, buffer, text, edits, spans);
        return;
    }
    state.undo_batch = 1;
    state.redo_batch = 1;
    let (a, b) = state.cursor.range();
    let _new_group = buffer.edit(a, b, text);
    let inserted = text.chars().count();
    let record = EditRecord {
        start: a,
        removed: b - a,
        inserted,
        multiline: text.contains('\n'),
    };
    transform_spans(spans, &record);
    edits.push(record);
    state.cursor = Cursor::collapsed(a + inserted);
    state.goal_col = None;
    state.galleys.clear();
    state.reveal_cursor = true;
    // Keep the horizontal range honest without scanning the whole file.
    let start_line = buffer.line_col(a).0;
    let end_line = buffer.line_col(a + inserted).0;
    for line in start_line..=end_line {
        state.max_line_chars = state.max_line_chars.max(buffer.line_len(line));
    }
}

/// Line range touched by the cursor/selection. A selection ending at column
/// zero does not steal the next line.
fn selected_lines(state: &EditorState, buffer: &Buffer) -> (usize, usize) {
    let (anchor, head) = state.cursor.range();
    let start = buffer.line_col(anchor).0;
    let end_char = if head > anchor {
        head.saturating_sub(1)
    } else {
        head
    };
    (start, buffer.line_col(end_char).0.max(start))
}

fn comment_marker(path: Option<&std::path::Path>) -> Option<&'static str> {
    let extension = path
        .and_then(|path| path.extension())
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "py" | "pyi" | "sh" | "bash" | "zsh" | "fish" | "ps1" | "psm1" | "rb" | "yaml" | "yml"
        | "toml" | "r" | "jl" | "nix" | "dockerfile" | "makefile" => Some("# "),
        "sql" | "lua" => Some("-- "),
        "bat" | "cmd" => Some("REM "),
        "ini" | "cfg" | "conf" | "properties" => Some("; "),
        "md" | "markdown" | "txt" | "rst" => None,
        _ => Some("// "),
    }
}

fn apply_edit_record(
    buffer: &mut Buffer,
    start: usize,
    remove: usize,
    insert: &str,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    let _ = buffer.edit(start, start + remove, insert);
    let record = EditRecord {
        start,
        removed: remove,
        inserted: insert.chars().count(),
        multiline: insert.contains('\n') || remove > 0,
    };
    transform_spans(spans, &record);
    edits.push(record);
}

fn toggle_comment(
    state: &mut EditorState,
    buffer: &mut Buffer,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    let Some(marker) = comment_marker(buffer.path()) else {
        return;
    };
    let marker_only = marker.trim_end();
    let (start_line, end_line) = selected_lines(state, buffer);
    let lines: Vec<String> = (start_line..=end_line)
        .map(|line| buffer.line(line))
        .collect();
    let mut non_empty = 0usize;
    let mut commented = 0usize;
    for line in &lines {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        non_empty += 1;
        if trimmed.starts_with(marker_only) {
            commented += 1;
        }
    }
    let uncomment = non_empty > 0 && commented == non_empty;

    let original_anchor = state.cursor.anchor;
    let original_head = state.cursor.head;
    let mut shift_anchor = 0isize;
    let mut shift_head = 0isize;
    let mut changed = 0usize;

    // Bottom-up, so earlier line offsets never move under us.
    for line_index in (start_line..=end_line).rev() {
        let line = &lines[line_index - start_line];
        let line_start = buffer.line_start_char(line_index);
        let indent = line
            .chars()
            .take_while(|ch| *ch == ' ' || *ch == '\t')
            .count();
        if uncomment {
            let after = &line[indent..];
            if !after.starts_with(marker_only) {
                continue;
            }
            let mut remove = marker_only.chars().count();
            if after.chars().nth(remove) == Some(' ') {
                remove += 1;
            }
            let at = line_start + indent;
            apply_edit_record(buffer, at, remove, "", edits, spans);
            changed += 1;
            if at <= original_anchor {
                shift_anchor -= remove as isize;
            }
            if at <= original_head {
                shift_head -= remove as isize;
            }
        } else {
            let at = line_start + indent;
            apply_edit_record(buffer, at, 0, marker, edits, spans);
            changed += 1;
            if at <= original_anchor {
                shift_anchor += marker.chars().count() as isize;
            }
            if at <= original_head {
                shift_head += marker.chars().count() as isize;
            }
        }
    }

    let len = buffer.len_chars();
    let anchor = (original_anchor as isize + shift_anchor).clamp(0, len as isize) as usize;
    let head = (original_head as isize + shift_head).clamp(0, len as isize) as usize;
    state.cursor = Cursor { anchor, head };
    state.goal_col = None;
    state.undo_batch = changed.max(1);
    state.redo_batch = 1;
    state.galleys.clear();
    state.reveal_cursor = true;
}

fn move_lines(
    state: &mut EditorState,
    buffer: &mut Buffer,
    up: bool,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    state.undo_batch = 1;
    state.redo_batch = 1;
    let line_count = buffer.line_count();
    if line_count == 0 {
        return;
    }
    let (start_line, end_line) = selected_lines(state, buffer);
    if up && start_line == 0 {
        return;
    }
    if !up && end_line + 1 >= line_count {
        return;
    }

    let block_start = buffer.line_start_char(start_line);
    let block_end = if end_line + 1 < line_count {
        buffer.line_start_char(end_line + 1)
    } else {
        buffer.len_chars()
    };
    let block = buffer.slice(block_start, block_end);
    if block.is_empty() {
        return;
    }

    let (replace_start, replace_end, new_text, new_block_start) = if up {
        let prev_start = buffer.line_start_char(start_line - 1);
        let prev = buffer.slice(prev_start, block_start);
        let new_text = if block.ends_with('\n') {
            format!("{block}{prev}")
        } else {
            let separator = if prev.ends_with("\r\n") { "\r\n" } else { "\n" };
            format!("{block}{separator}{}", prev.trim_end_matches(['\n', '\r']))
        };
        (prev_start, block_end, new_text, prev_start)
    } else {
        let next_start = block_end;
        let next_end = if end_line + 2 < line_count {
            buffer.line_start_char(end_line + 2)
        } else {
            buffer.len_chars()
        };
        let next = buffer.slice(next_start, next_end);
        let (new_text, shifted_start) = if block.ends_with('\n') {
            if next.ends_with('\n') {
                (format!("{next}{block}"), block_start + next.chars().count())
            } else {
                let separator = if block.ends_with("\r\n") {
                    "\r\n"
                } else {
                    "\n"
                };
                (
                    format!("{next}{separator}{}", block.trim_end_matches(['\n', '\r'])),
                    block_start + next.chars().count() + separator.chars().count(),
                )
            }
        } else {
            return;
        };
        (block_start, next_end, new_text, shifted_start)
    };

    let head_offset = state.cursor.head.saturating_sub(block_start);
    let anchor_offset = state.cursor.anchor.saturating_sub(block_start);
    apply_edit_record(
        buffer,
        replace_start,
        replace_end.saturating_sub(replace_start),
        &new_text,
        edits,
        spans,
    );
    state.cursor = Cursor {
        anchor: (new_block_start + anchor_offset).min(buffer.len_chars()),
        head: (new_block_start + head_offset).min(buffer.len_chars()),
    };
    state.goal_col = None;
    state.galleys.clear();
    state.reveal_cursor = true;
}

fn duplicate_lines(
    state: &mut EditorState,
    buffer: &mut Buffer,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    state.undo_batch = 1;
    state.redo_batch = 1;
    let line_count = buffer.line_count();
    if line_count == 0 {
        return;
    }
    let (start_line, end_line) = selected_lines(state, buffer);
    let block_start = buffer.line_start_char(start_line);
    let block_end = if end_line + 1 < line_count {
        buffer.line_start_char(end_line + 1)
    } else {
        buffer.len_chars()
    };
    let block = buffer.slice(block_start, block_end);
    if block.is_empty() {
        return;
    }
    let has_newline = block.ends_with('\n');
    let insert = if has_newline {
        block
    } else {
        format!("\n{block}")
    };
    let duplicate_start = if has_newline {
        block_end
    } else {
        block_end + 1
    };
    let head_offset = state.cursor.head.saturating_sub(block_start);
    let anchor_offset = state.cursor.anchor.saturating_sub(block_start);
    apply_edit_record(buffer, block_end, 0, &insert, edits, spans);
    state.cursor = Cursor {
        anchor: (duplicate_start + anchor_offset).min(buffer.len_chars()),
        head: (duplicate_start + head_offset).min(buffer.len_chars()),
    };
    state.goal_col = None;
    state.galleys.clear();
    state.reveal_cursor = true;
}

fn delete_selection(
    state: &mut EditorState,
    buffer: &mut Buffer,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    if state.cursor.is_selection() {
        state.undo_batch = 1;
        state.redo_batch = 1;
        let (a, b) = state.cursor.range();
        let _new_group = buffer.edit(a, b, "");
        let record = EditRecord {
            start: a,
            removed: b - a,
            inserted: 0,
            multiline: false,
        };
        transform_spans(spans, &record);
        edits.push(record);
        state.cursor = Cursor::collapsed(a);
        state.goal_col = None;
        state.galleys.clear();
        state.reveal_cursor = true;
    }
}

fn after_undo(state: &mut EditorState, buffer: &Buffer) {
    state.galleys.clear();
    state.extra_cursors.clear();
    state.cursor = Cursor::collapsed(state.cursor.head.min(buffer.len_chars()));
    state.goal_col = None;
    state.reveal_cursor = true;
}

// ---- keyboard ------------------------------------------------------------------

fn word_range_at(buffer: &Buffer, position: usize) -> Option<(usize, usize)> {
    let mut start = position;
    while start > 0 && buffer.char_at(start - 1).is_some_and(buffer::is_word_char) {
        start -= 1;
    }
    let mut end = position;
    while end < buffer.len_chars() && buffer.char_at(end).is_some_and(buffer::is_word_char) {
        end += 1;
    }
    (end > start).then_some((start, end))
}

fn select_next_occurrence(state: &mut EditorState, buffer: &Buffer) {
    let (a, b) = state.cursor.range();
    if a == b {
        if let Some((start, end)) = word_range_at(buffer, a) {
            state.cursor = Cursor {
                anchor: start,
                head: end,
            };
            state.reveal_cursor = true;
        }
        return;
    }

    let needle = buffer.slice(a, b);
    if needle.is_empty() {
        return;
    }
    let mut after = b;
    for cursor in &state.extra_cursors {
        after = after.max(cursor.range().1);
    }
    let tail = buffer.slice(after, buffer.len_chars());
    let Some(byte) = tail.find(&needle) else {
        return;
    };
    let start = after + tail[..byte].chars().count();
    let end = start + needle.chars().count();
    if state
        .extra_cursors
        .iter()
        .any(|cursor| cursor.range() == (start, end))
    {
        return;
    }
    let previous = state.cursor;
    state.cursor = Cursor {
        anchor: start,
        head: end,
    };
    state.extra_cursors.push(previous);
    state.extra_cursors.sort_by_key(|cursor| cursor.range().0);
    state.galleys.clear();
    state.reveal_cursor = true;
}

fn handle_key(
    state: &mut EditorState,
    buffer: &mut Buffer,
    key: Key,
    mods: Modifiers,
    m: &Metrics,
    viewport_h: f32,
    edits: &mut EditLog,
    spans: &mut Option<Arc<Vec<Span>>>,
) {
    let len = buffer.len_chars();

    if key == Key::Escape && !state.extra_cursors.is_empty() {
        state.clear_extra_cursors();
        return;
    }
    if !state.extra_cursors.is_empty()
        && (matches!(
            key,
            Key::ArrowLeft
                | Key::ArrowRight
                | Key::ArrowUp
                | Key::ArrowDown
                | Key::Home
                | Key::End
                | Key::PageUp
                | Key::PageDown
                | Key::Enter
                | Key::Tab
        ) || (mods.ctrl && matches!(key, Key::A | Key::Backspace | Key::Delete)))
    {
        state.clear_extra_cursors();
    }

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
                let count = if mods.shift {
                    state.redo_batch.max(1)
                } else {
                    state.undo_batch.max(1)
                };
                let mut applied = 0usize;
                for _ in 0..count {
                    let change = if mods.shift {
                        buffer.redo()
                    } else {
                        buffer.undo()
                    };
                    let Some(e) = change else {
                        break;
                    };
                    let record = record_undo_redo(&e);
                    transform_spans(spans, &record);
                    edits.push(record);
                    state.cursor = Cursor::collapsed(if mods.shift {
                        e.start + e.inserted.chars().count()
                    } else {
                        e.start
                    });
                    applied += 1;
                }
                if applied > 0 {
                    if mods.shift {
                        state.undo_batch = applied;
                        state.redo_batch = 1;
                    } else {
                        state.redo_batch = applied;
                        state.undo_batch = 1;
                    }
                }
                after_undo(state, buffer);
                return;
            }
            Key::Y => {
                let count = state.redo_batch.max(1);
                let mut applied = 0usize;
                for _ in 0..count {
                    let Some(e) = buffer.redo() else {
                        break;
                    };
                    let record = record_undo_redo(&e);
                    transform_spans(spans, &record);
                    edits.push(record);
                    state.cursor = Cursor::collapsed(e.start + e.inserted.chars().count());
                    applied += 1;
                }
                if applied > 0 {
                    state.undo_batch = applied;
                    state.redo_batch = 1;
                }
                after_undo(state, buffer);
                return;
            }
            Key::A => {
                state.cursor = Cursor {
                    anchor: 0,
                    head: len,
                };
                state.goal_col = None;
                state.reveal_cursor = true;
                return;
            }
            Key::Slash => {
                toggle_comment(state, buffer, edits, spans);
                return;
            }
            Key::D => {
                select_next_occurrence(state, buffer);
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
            Key::Backspace => {
                state.undo_batch = 1;
                state.redo_batch = 1;
                if state.cursor.is_selection() {
                    delete_selection(state, buffer, edits, spans);
                } else {
                    let start = buffer::word_prev(buffer, state.cursor.head);
                    delete_span(state, buffer, start, state.cursor.head, edits, spans);
                }
                return;
            }
            Key::Delete => {
                state.undo_batch = 1;
                state.redo_batch = 1;
                if state.cursor.is_selection() {
                    delete_selection(state, buffer, edits, spans);
                } else {
                    let end = buffer::word_next(buffer, state.cursor.head);
                    delete_span(state, buffer, state.cursor.head, end, edits, spans);
                }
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

    if mods.alt && matches!(key, Key::ArrowUp | Key::ArrowDown) {
        if mods.shift {
            duplicate_lines(state, buffer, edits, spans);
        } else {
            move_lines(state, buffer, key == Key::ArrowUp, edits, spans);
        }
        return;
    }

    match key {
        Key::Enter => {
            if state.auto_close_tags && !state.cursor.is_selection() {
                if let Some((text, caret_offset)) = empty_tag_expansion(buffer, state.cursor.head) {
                    let caret = state.cursor.head;
                    insert_text(state, buffer, &text, edits, spans);
                    state.cursor = Cursor::collapsed(caret + caret_offset);
                    state.goal_col = None;
                    state.galleys.clear();
                    state.reveal_cursor = true;
                    return;
                }
            }
            let indent = auto_indent(buffer, state.cursor.head);
            insert_text(state, buffer, &format!("\n{indent}"), edits, spans);
        }
        Key::Tab if mods.shift => unindent_line(state, buffer, edits, spans),
        Key::Tab => {
            let spaces = tab_stop_width(buffer, state.cursor.head);
            let text = " ".repeat(spaces);
            insert_text(state, buffer, &text, edits, spans);
        }
        Key::Backspace => {
            if !state.extra_cursors.is_empty() {
                delete_all_cursors(state, buffer, true, edits, spans);
                state.goal_col = None;
                return;
            }
            state.undo_batch = 1;
            state.redo_batch = 1;
            if state.cursor.is_selection() {
                delete_selection(state, buffer, edits, spans);
            } else if state.cursor.head > 0 {
                let head = state.cursor.head;
                let previous = buffer.char_at(head - 1);
                let next = buffer.char_at(head);
                if previous.is_some_and(|open| matching_close(open) == next) {
                    let _ = buffer.edit(head - 1, head + 1, "");
                    let record = EditRecord {
                        start: head - 1,
                        removed: 2,
                        inserted: 0,
                        multiline: false,
                    };
                    transform_spans(spans, &record);
                    edits.push(record);
                    state.cursor = Cursor::collapsed(head - 1);
                } else {
                    let a = head - 1;
                    let _new_group = buffer.edit(a, head, "");
                    let record = EditRecord {
                        start: a,
                        removed: 1,
                        inserted: 0,
                        multiline: false,
                    };
                    transform_spans(spans, &record);
                    edits.push(record);
                    state.cursor = Cursor::collapsed(a);
                }
                state.galleys.clear();
                state.reveal_cursor = true;
            }
            state.goal_col = None;
        }
        Key::Delete => {
            if !state.extra_cursors.is_empty() {
                delete_all_cursors(state, buffer, false, edits, spans);
                state.goal_col = None;
                return;
            }
            state.undo_batch = 1;
            state.redo_batch = 1;
            if state.cursor.is_selection() {
                delete_selection(state, buffer, edits, spans);
            } else if state.cursor.head < len {
                let at = state.cursor.head;
                let _new_group = buffer.edit(at, at + 1, "");
                let record = EditRecord {
                    start: at,
                    removed: 1,
                    inserted: 0,
                    multiline: false,
                };
                transform_spans(spans, &record);
                edits.push(record);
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
        Key::PageUp | Key::PageDown => {
            let rows = (viewport_h / m.row_height).max(1.0) as usize;
            let down = key == Key::PageDown;
            let to = if state.wrap_active {
                let (visual, col) = visual_for_char(state, buffer, state.cursor.head);
                let total = state.visual_rows.len().max(1);
                let target = if down {
                    (visual + rows).min(total - 1)
                } else {
                    visual.saturating_sub(rows)
                };
                char_for_visual(state, buffer, target, col)
            } else {
                let (line, col) = buffer.line_col(state.cursor.head);
                if down {
                    buffer.char_of(
                        (line + rows).min(buffer.line_count().saturating_sub(1)),
                        col,
                    )
                } else {
                    buffer.char_of(line.saturating_sub(rows), col)
                }
            };
            jump(state, to, mods.shift);
        }
        _ => {}
    }
}

/// Transform the existing spans through an edit before the next paint.
/// This same reversible transform is used for normal edits, undo and redo.
fn transform_spans(spans: &mut Option<Arc<Vec<Span>>>, edit: &EditRecord) {
    let Some(current) = spans.as_mut() else {
        return;
    };

    let old = Arc::make_mut(current);
    let start = edit.start;
    let removed_end = start + edit.removed;
    let delta = edit.inserted as isize - edit.removed as isize;

    // Pick an adjacent syntax class for newly inserted characters. Prefer
    // the span containing the edit point, then the preceding token, then the
    // following token. Identifier/plain text remains the base foreground.
    let inherited = if edit.inserted > 0 && !edit.multiline {
        old.iter()
            .find(|s| s.start <= start && start < s.end)
            .or_else(|| old.iter().rev().find(|s| s.end == start))
            .or_else(|| old.iter().find(|s| s.start == removed_end))
            .map(|s| s.style)
    } else {
        None
    };

    let mut next = Vec::with_capacity(old.len() + 2);
    for span in old.iter() {
        if span.end <= start {
            next.push(span.clone());
        } else if span.start >= removed_end {
            // At a pure insertion point, spans starting there move right.
            next.push(Span {
                start: add_signed(span.start, delta),
                end: add_signed(span.end, delta),
                style: span.style,
            });
        } else {
            if span.start < start {
                next.push(Span {
                    start: span.start,
                    end: start,
                    style: span.style,
                });
            }
            if span.end > removed_end {
                next.push(Span {
                    start: start + edit.inserted,
                    end: add_signed(span.end, delta),
                    style: span.style,
                });
            }
        }
    }

    if let Some(style) = inherited.filter(|_| edit.inserted > 0) {
        next.push(Span {
            start,
            end: start + edit.inserted,
            style,
        });
    }

    next.sort_by_key(|s| (s.start, s.end));
    let mut merged: Vec<Span> = Vec::with_capacity(next.len());
    for span in next.into_iter().filter(|s| s.end > s.start) {
        if let Some(last) = merged.last_mut() {
            if last.style == span.style && last.end == span.start {
                last.end = span.end;
                continue;
            }
        }
        merged.push(span);
    }
    *old = merged;
}

fn add_signed(value: usize, delta: isize) -> usize {
    value.saturating_add_signed(delta)
}

/// Record an undo/redo's applied change for span transformation.
fn record_undo_redo(e: &glyph_core::buffer::Edit) -> EditRecord {
    EditRecord {
        start: e.start,
        removed: e.removed.chars().count(),
        inserted: e.inserted.chars().count(),
        multiline: e.inserted.contains('\n'),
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
    let line_char_count = text.chars().count();
    let line_end = line_start + line_char_count;
    let mut byte_bounds: Vec<usize> = text.char_indices().map(|(byte, _)| byte).collect();
    byte_bounds.push(text.len());

    let mut job = egui::text::LayoutJob::default();
    let mut consumed = 0usize;

    if let Some(spans) = spans {
        let mut idx = spans.partition_point(|s| s.end <= line_start);
        while idx < spans.len() && spans[idx].start < line_end {
            let span = &spans[idx];
            let s = (span.start.max(line_start) - line_start).min(line_char_count);
            let e = (span.end.min(line_end) - line_start).min(line_char_count);
            idx += 1;
            if e <= s || e <= consumed {
                continue;
            }
            let s = s.max(consumed);
            if s > consumed {
                job.append(
                    &text[byte_bounds[consumed]..byte_bounds[s]],
                    0.0,
                    egui::text::TextFormat::simple(m.font_id.clone(), theme.fg),
                );
            }
            job.append(
                &text[byte_bounds[s]..byte_bounds[e]],
                0.0,
                egui::text::TextFormat::simple(m.font_id.clone(), theme.style_color(span.style)),
            );
            consumed = e;
        }
    }
    if consumed < line_char_count {
        job.append(
            &text[byte_bounds[consumed]..],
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
    let total_rows = if state.wrap_active {
        state.visual_rows.len().max(1)
    } else {
        total_lines
    };
    let first = row_at(rect, m, state.scroll_y, rect.top()).min(total_rows - 1);
    let last = row_at(rect, m, state.scroll_y, rect.bottom()).min(total_rows - 1);

    if state.wrap_active {
        for visual in first..=last {
            let row = state.visual_rows[visual];
            let y = rect.top() + TOP_PAD + visual as f32 * m.row_height - state.scroll_y;
            let galley = line_galley(ctx, state, buffer, m, theme, row.line, spans);
            let segment_cols = row.end.saturating_sub(row.start);
            let clip = Rect::from_min_max(
                Pos2::new(t_left, y),
                Pos2::new(
                    (t_left + segment_cols as f32 * m.char_width).min(rect.right()),
                    y + m.row_height,
                ),
            );
            painter.with_clip_rect(clip).galley(
                Pos2::new(t_left - row.start as f32 * m.char_width, y),
                galley,
                theme.fg,
            );
        }
    } else {
        for row in first..=last {
            state.max_line_chars = state.max_line_chars.max(buffer.line_len(row));
            let galley = line_galley(ctx, state, buffer, m, theme, row, spans);
            let pos = Pos2::new(
                t_left - state.scroll_x,
                rect.top() + TOP_PAD + row as f32 * m.row_height - state.scroll_y,
            );
            painter.galley(pos, galley, theme.fg);
        }
    }

    // Gutter: pinned during horizontal scroll — the code slides underneath
    // a background mask while the numbers stay put.
    let gutter_right = t_left - GUTTER_GAP;
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(rect.left(), rect.top()),
            Pos2::new(gutter_right, rect.bottom()),
        ),
        0.0,
        theme.bg,
    );
    for visual in first..=last {
        let (line, first_of_line) = if state.wrap_active {
            let row = state.visual_rows[visual];
            (row.line, row.start == 0)
        } else {
            (visual, true)
        };
        if !first_of_line {
            continue;
        }
        painter.text(
            Pos2::new(
                gutter_right,
                rect.top() + TOP_PAD + visual as f32 * m.row_height - state.scroll_y,
            ),
            Align2::RIGHT_TOP,
            &(line + 1).to_string(),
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
    for cursor in std::iter::once(&state.cursor).chain(state.extra_cursors.iter()) {
        if cursor.is_selection() {
            let (a, b) = cursor.range();
            paint_selection_range(
                state,
                buffer,
                painter,
                m,
                rect,
                gutter_w,
                total_lines,
                theme,
                a,
                b,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_selection_range(
    state: &EditorState,
    buffer: &Buffer,
    painter: &egui::Painter,
    m: &Metrics,
    rect: Rect,
    gutter_w: f32,
    total_lines: usize,
    theme: &Theme,
    a: usize,
    b: usize,
) {
    let (start_line, start_col) = buffer.line_col(a);
    let (end_line, end_col) = buffer.line_col(b);
    let t_left = text_left(rect, gutter_w);
    let sel =
        Color32::from_rgba_unmultiplied(theme.accent.r(), theme.accent.g(), theme.accent.b(), 36);

    if state.wrap_active {
        for (visual, row) in state.visual_rows.iter().enumerate() {
            let row_start = buffer.char_of(row.line, row.start);
            let row_end = buffer.char_of(row.line, row.end);
            let a = a.max(row_start);
            let b = b.min(row_end);
            if b <= a {
                continue;
            }
            let x0 = t_left + (a - row_start) as f32 * m.char_width;
            let x1 = t_left + (b - row_start) as f32 * m.char_width;
            let y = rect.top() + TOP_PAD + visual as f32 * m.row_height - state.scroll_y;
            if y < rect.top() - m.row_height || y > rect.bottom() {
                continue;
            }
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + m.row_height)),
                0.0,
                sel,
            );
        }
        return;
    }

    for line in start_line..=end_line.min(total_lines - 1) {
        let col_a = if line == start_line { start_col } else { 0 };
        let col_b = if line == end_line {
            end_col
        } else {
            buffer.line_len(line)
        };
        if col_b == col_a {
            continue;
        }
        let x0 = t_left + col_a as f32 * m.char_width - state.scroll_x;
        let x1 = t_left + col_b as f32 * m.char_width - state.scroll_x;
        let y = rect.top() + TOP_PAD + line as f32 * m.row_height - state.scroll_y;
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + m.row_height)),
            0.0,
            sel,
        );
    }
}

/// Split a wrapped find match into one segment per visual row. Columns are
/// relative to each row, so a match that crosses a wrap boundary highlights
/// its tail as well as its head.
fn wrapped_marker_segments(
    state: &EditorState,
    buffer: &Buffer,
    start: usize,
    len: usize,
) -> Vec<(usize, usize, usize)> {
    if !state.wrap_active || len == 0 {
        return Vec::new();
    }
    let (start_visual, start_col) = visual_for_char(state, buffer, start);
    let (end_visual, end_col) = visual_for_char(state, buffer, start + len);
    let mut segments = Vec::with_capacity(end_visual.saturating_sub(start_visual) + 1);
    for visual in start_visual..=end_visual {
        let Some(row) = state.visual_rows.get(visual).copied() else {
            break;
        };
        let available = row.end.saturating_sub(row.start);
        let x0 = if visual == start_visual {
            start_col.min(available)
        } else {
            0
        };
        let x1 = if visual == end_visual {
            end_col.min(available)
        } else {
            available
        };
        if x1 > x0 {
            segments.push((visual, x0, x1));
        }
    }
    segments
}

/// Draw search-match underlays while a find/replace overlay is open.
#[allow(clippy::too_many_arguments)]
fn paint_find_markers(
    state: &EditorState,
    buffer: &Buffer,
    painter: &egui::Painter,
    m: &Metrics,
    rect: Rect,
    gutter_w: f32,
    total_lines: usize,
    theme: &Theme,
    markers: &[FindMarker],
) {
    if markers.is_empty() {
        return;
    }
    let t_left = text_left(rect, gutter_w);
    for marker in markers {
        let fill = Color32::from_rgba_unmultiplied(
            theme.accent.r(),
            theme.accent.g(),
            theme.accent.b(),
            if marker.current { 92 } else { 30 },
        );
        if state.wrap_active {
            for (visual, col0, col1) in
                wrapped_marker_segments(state, buffer, marker.start, marker.len)
            {
                let x0 = t_left + col0 as f32 * m.char_width;
                let x1 = t_left + col1 as f32 * m.char_width;
                let y = rect.top() + TOP_PAD + visual as f32 * m.row_height - state.scroll_y;
                if y < rect.top() - m.row_height || y > rect.bottom() {
                    continue;
                }
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + m.row_height)),
                    0.0,
                    fill,
                );
            }
            continue;
        }
        let (line, col) = buffer.line_col(marker.start);
        if line > total_lines.saturating_sub(1) {
            continue;
        }
        let end_col = col + marker.len;
        let x0 = t_left + col as f32 * m.char_width - state.scroll_x;
        let x1 = t_left + end_col as f32 * m.char_width - state.scroll_x;
        let y = rect.top() + TOP_PAD + line as f32 * m.row_height - state.scroll_y;
        if y < rect.top() - m.row_height || y > rect.bottom() {
            continue;
        }
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + m.row_height)),
            0.0,
            fill,
        );
    }
}

/// A barely-there tint on the caret's row — the calm editor staple. Hidden
/// while a selection is active so it never fights the selection highlight.
fn paint_current_line(
    state: &EditorState,
    buffer: &Buffer,
    painter: &egui::Painter,
    m: &Metrics,
    rect: Rect,
    total_lines: usize,
    theme: &Theme,
) {
    if state.cursor.is_selection() {
        return;
    }
    let (line, _) = buffer.line_col(state.cursor.head);
    if line > total_lines.saturating_sub(1) {
        return;
    }
    let tint = Color32::from_rgba_unmultiplied(theme.fg.r(), theme.fg.g(), theme.fg.b(), 8);
    if state.wrap_active {
        let line = line.min(state.line_first_row.len().saturating_sub(2));
        let first = state.line_first_row[line];
        let last = state.line_first_row[line + 1];
        for visual in first..last {
            let y = rect.top() + TOP_PAD + visual as f32 * m.row_height - state.scroll_y;
            if y < rect.top() - m.row_height || y > rect.bottom() {
                continue;
            }
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(rect.left(), y),
                    Pos2::new(rect.right(), y + m.row_height),
                ),
                0.0,
                tint,
            );
        }
        return;
    }
    let y = rect.top() + TOP_PAD + line as f32 * m.row_height - state.scroll_y;
    if y < rect.top() - m.row_height || y > rect.bottom() {
        return;
    }
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(rect.left(), y),
            Pos2::new(rect.right(), y + m.row_height),
        ),
        0.0,
        tint,
    );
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
    for head in std::iter::once(state.cursor.head)
        .chain(state.extra_cursors.iter().map(|cursor| cursor.head))
    {
        paint_caret_at(
            state,
            buffer,
            painter,
            m,
            rect,
            gutter_w,
            total_lines,
            theme,
            head,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_caret_at(
    state: &EditorState,
    buffer: &Buffer,
    painter: &egui::Painter,
    m: &Metrics,
    rect: Rect,
    gutter_w: f32,
    total_lines: usize,
    theme: &Theme,
    head: usize,
) {
    // Static caret: always visible, never blinks.
    if state.wrap_active {
        let (visual, col) = visual_for_char(state, buffer, head);
        let x = text_left(rect, gutter_w) + col as f32 * m.char_width;
        let y = rect.top() + TOP_PAD + visual as f32 * m.row_height - state.scroll_y;
        if y < rect.top() - m.row_height || y > rect.bottom() {
            return;
        }
        painter.rect_filled(
            Rect::from_min_size(Pos2::new(x, y), Vec2::new(2.0, m.row_height)),
            0.0,
            theme.accent,
        );
        return;
    }
    let (line, col) = buffer.line_col(head);
    if line > total_lines - 1 {
        return;
    }
    let x = text_left(rect, gutter_w) + col as f32 * m.char_width - state.scroll_x;
    let y = rect.top() + TOP_PAD + line as f32 * m.row_height - state.scroll_y;
    if y < rect.top() - m.row_height || y > rect.bottom() {
        return;
    }
    painter.rect_filled(
        Rect::from_min_size(Pos2::new(x, y), Vec2::new(2.0, m.row_height)),
        0.0,
        theme.accent,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrapped_state() -> EditorState {
        let mut state = EditorState::default();
        state.wrap_active = true;
        state.visual_rows = vec![
            VisualRow {
                line: 0,
                start: 0,
                end: 4,
            },
            VisualRow {
                line: 0,
                start: 4,
                end: 8,
            },
            VisualRow {
                line: 0,
                start: 8,
                end: 10,
            },
        ];
        state.line_first_row = vec![0, 3];
        state
    }

    #[test]
    #[ignore = "manual performance check"]
    fn wrap_layout_benchmark_4k_lines() {
        let line = "word ".repeat(40);
        let text = vec![line; 4_000].join("\n");
        let buffer = Buffer::from_text(&text);
        let mut state = EditorState::default();
        state.word_wrap = true;
        let metrics = Metrics {
            font_id: FontId::monospace(14.0),
            row_height: 20.0,
            char_width: 8.0,
        };
        let started = std::time::Instant::now();
        ensure_wrap_layout(&mut state, &buffer, &metrics, 900.0);
        eprintln!(
            "wrap layout {} lines / {} chars: {:?} ({} visual rows)",
            buffer.line_count(),
            buffer.len_chars(),
            started.elapsed(),
            state.visual_rows.len()
        );
    }

    #[test]
    fn double_click_word_boundaries_find_the_identifier() {
        let buffer = Buffer::from_text("let value = other;\n");
        assert_eq!(word_range_at(&buffer, 6), Some((4, 9)));
        assert_eq!(word_range_at(&buffer, 4), Some((4, 9)));
        assert_eq!(word_range_at(&buffer, 9), Some((4, 9)));
        assert_eq!(word_range_at(&buffer, 10), None);
    }

    #[test]
    fn wrapped_find_marker_splits_across_rows() {
        let buffer = Buffer::from_text("abcdefghij");
        let state = wrapped_state();
        assert_eq!(
            wrapped_marker_segments(&state, &buffer, 2, 6),
            vec![(0, 2, 4), (1, 0, 4)]
        );
        assert_eq!(
            wrapped_marker_segments(&state, &buffer, 2, 7),
            vec![(0, 2, 4), (1, 0, 4), (2, 0, 1)]
        );
    }
}
