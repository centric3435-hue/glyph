//! The app: one text surface + a whisper-thin status strip. Nothing else.

use crate::editor::{self, EditorState, FindMarker};
use crate::highlight_worker::HighlightHandle;
use crate::theme::{Theme, ThemeName};
use crate::workspace_worker::WorkspaceWorker;
use eframe::egui::{self, Color32, Key, Modifiers, TextEdit};
use glyph_core::buffer::Buffer;
use glyph_core::fs;
use glyph_core::highlight::lang_for_path;
#[cfg(test)]
use glyph_core::highlight::{Span, Style};
use glyph_core::search::{self, Match, SearchOptions};
use glyph_core::workspace::{FileMatch, RecentEntry, WorkspaceIndex};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HIGHLIGHT_DEBOUNCE: Duration = Duration::from_millis(150);
const RECENT_LIMIT: usize = 200;
const SWITCHER_LIMIT: usize = 12;
const WS_SEARCH_MAX_MATCHES: usize = 200;
const WS_SEARCH_MAX_FILE: u64 = 2 * 1024 * 1024;
const WS_SEARCH_DEBOUNCE: Duration = Duration::from_millis(200);
const OVERLAY_ANIM: f32 = 0.12; // seconds; soft fade + slide

/// Three deliberate type sizes — no fiddly 27-step zoom. Large is the
/// default: code should feel comfortable, not cramped.
const FONT_PRESETS: [(f32, &str); 3] = [(14.0, "Small"), (17.0, "Medium"), (20.0, "Large")];
const DEFAULT_FONT_SIZE: f32 = 20.0;

fn preset_index(size: f32) -> usize {
    let mut best = 0;
    let mut best_diff = f32::MAX;
    for (i, (preset, _)) in FONT_PRESETS.iter().enumerate() {
        let diff = (preset - size).abs();
        if diff < best_diff {
            best_diff = diff;
            best = i;
        }
    }
    best
}

/// Only the three presets exist; anything else (old free-form sizes)
/// lands on the default Large so the editor feels right.
fn settings_font_size(settings: &Settings) -> f32 {
    if FONT_PRESETS
        .iter()
        .any(|(preset, _)| (preset - settings.font_size).abs() < 0.1)
    {
        settings.font_size
    } else {
        DEFAULT_FONT_SIZE
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Settings {
    theme: String,
    font_size: f32,
    /// Path to File Pilot's exe, for the "Reveal in File Pilot" command.
    /// Empty/None → auto-detect the standard install location.
    #[serde(default)]
    file_pilot: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "everforest".into(),
            font_size: DEFAULT_FONT_SIZE,
            file_pilot: None,
        }
    }
}

#[derive(Default)]
struct SwitcherState {
    open: bool,
    query: String,
    selected: usize,
    focus_query: bool,
}

/// All find/replace/goto/workspace-search overlays. At most one is open;
/// while any is, keyboard input goes to the overlay, not the editor.
#[derive(Default)]
struct SearchState {
    find_open: bool,
    replace_open: bool,
    goto_open: bool,
    ws_open: bool,
    query: String,
    replacement: String,
    goto_text: String,
    ws_query: String,
    ws_seen: String,
    ws_results: Vec<WsMatch>,
    ws_selected: usize,
    ws_debounce: Option<Instant>,
    current: usize,
    focus: bool,
    /// When this overlay was opened — drives the soft fade/slide.
    opened_at: Option<Instant>,
    /// The query whose first match the caret already jumped to. Typing a
    /// new character re-follows; cycling with Enter doesn't.
    followed_query: String,
}

impl SearchState {
    fn any_open(&self) -> bool {
        self.find_open || self.replace_open || self.goto_open || self.ws_open
    }

    fn close_all(&mut self) {
        self.find_open = false;
        self.replace_open = false;
        self.goto_open = false;
        self.ws_open = false;
        self.query.clear();
        self.goto_text.clear();
        self.ws_query.clear();
        self.ws_results.clear();
        self.ws_selected = 0;
        self.current = 0;
        self.followed_query.clear();
        self.opened_at = None;
        self.focus = true;
    }

    fn open_find(&mut self) {
        self.close_all();
        self.find_open = true;
        self.opened_at = Some(Instant::now());
        self.focus = true;
    }

    fn open_replace(&mut self) {
        self.close_all();
        self.replace_open = true;
        self.opened_at = Some(Instant::now());
        self.focus = true;
    }

    fn open_goto(&mut self) {
        self.close_all();
        self.goto_open = true;
        self.opened_at = Some(Instant::now());
        self.focus = true;
    }

    fn open_ws(&mut self) {
        self.close_all();
        self.ws_open = true;
        self.ws_seen.clear();
        self.ws_debounce = None;
        self.opened_at = Some(Instant::now());
        self.focus = true;
    }

    /// Eased 0→1 progress of the open animation (1.0 when fully shown).
    fn anim_t(&self) -> f32 {
        let Some(t0) = self.opened_at else {
            return 1.0;
        };
        let p = (t0.elapsed().as_secs_f32() / OVERLAY_ANIM).min(1.0);
        1.0 - (1.0 - p).powi(3)
    }
}

#[derive(Clone, Debug)]
struct WsMatch {
    path: PathBuf,
    display: String,
    line: usize,
    col: usize,
    snippet: String,
}

/// Keyboard-driven file browser — replaces the native file dialogs.
#[derive(Default)]
struct BrowserState {
    open: bool,
    /// true → Enter on a directory sets it as the workspace.
    workspace_mode: bool,
    dir: PathBuf,
    entries: Vec<BrowseEntry>,
    selected: usize,
    filter: String,
    focus: bool,
}

#[derive(Clone, Debug)]
struct BrowseEntry {
    name: String,
    path: PathBuf,
    is_dir: bool,
}

/// Path-input overlay for saving untitled buffers.
#[derive(Default)]
struct SaveAsState {
    open: bool,
    path: String,
    focus: bool,
}

/// Ctrl+P entries: folders (drill in) and files (open).
#[derive(Clone, Debug)]
enum SwitchEntry {
    Dir {
        display: String,
        path: PathBuf,
        score: i64,
    },
    File(FileMatch),
}

impl SwitchEntry {
    fn display(&self) -> &str {
        match self {
            SwitchEntry::Dir { display, .. } => display,
            SwitchEntry::File(f) => &f.display,
        }
    }
}

/// Ctrl+Shift+P: commands and files in one box.
#[derive(Default)]
struct PaletteState {
    open: bool,
    query: String,
    selected: usize,
    focus: bool,
}

struct CommandDef {
    label: &'static str,
    shortcut: &'static str,
    run: fn(&mut Glyph, &egui::Context),
}

static COMMANDS: std::sync::OnceLock<Vec<CommandDef>> = std::sync::OnceLock::new();

fn command_list() -> &'static [CommandDef] {
    COMMANDS.get_or_init(|| {
        vec![
            CommandDef {
                label: "Toggle theme",
                shortcut: "Ctrl+Shift+D",
                run: |glyph, ctx| glyph.toggle_theme(ctx),
            },
            CommandDef {
                label: "Font size: Large (default)",
                shortcut: "Ctrl+Plus",
                run: |glyph, ctx| glyph.set_font_size(ctx, FONT_PRESETS[2].0),
            },
            CommandDef {
                label: "Font size: Medium",
                shortcut: "",
                run: |glyph, ctx| glyph.set_font_size(ctx, FONT_PRESETS[1].0),
            },
            CommandDef {
                label: "Font size: Small",
                shortcut: "Ctrl+Minus",
                run: |glyph, ctx| glyph.set_font_size(ctx, FONT_PRESETS[0].0),
            },
            CommandDef {
                label: "Increase font size",
                shortcut: "Ctrl+Plus",
                run: |glyph, ctx| glyph.step_font(ctx, true),
            },
            CommandDef {
                label: "Decrease font size",
                shortcut: "Ctrl+Minus",
                run: |glyph, ctx| glyph.step_font(ctx, false),
            },
            CommandDef {
                label: "Find in file",
                shortcut: "Ctrl+F",
                run: |glyph, _ctx| {
                    glyph.switcher.open = false;
                    glyph.search.open_find();
                },
            },
            CommandDef {
                label: "Replace",
                shortcut: "Ctrl+H",
                run: |glyph, _ctx| {
                    glyph.switcher.open = false;
                    glyph.search.open_replace();
                },
            },
            CommandDef {
                label: "Go to line",
                shortcut: "Ctrl+G",
                run: |glyph, _ctx| {
                    glyph.switcher.open = false;
                    glyph.search.open_goto();
                },
            },
            CommandDef {
                label: "Search workspace",
                shortcut: "Ctrl+Shift+F",
                run: |glyph, _ctx| {
                    glyph.switcher.open = false;
                    glyph.search.open_ws();
                },
            },
            CommandDef {
                label: "Find file in workspace",
                shortcut: "Ctrl+P",
                run: |glyph, _ctx| glyph.open_switcher(),
            },
            CommandDef {
                label: "Save file",
                shortcut: "Ctrl+S",
                run: |glyph, _ctx| glyph.save(),
            },
            CommandDef {
                label: "Open file…",
                shortcut: "Ctrl+O",
                run: |glyph, _ctx| glyph.open_browser(false),
            },
            CommandDef {
                label: "Open workspace…",
                shortcut: "Ctrl+Shift+O",
                run: |glyph, _ctx| glyph.open_browser(true),
            },
            CommandDef {
                label: "Reveal in File Pilot",
                shortcut: "",
                run: |glyph, _ctx| glyph.reveal_in_file_pilot(),
            },
        ]
    })
}

#[derive(Clone)]
enum PaletteEntry {
    Command { index: usize, score: i64 },
    File(FileMatch),
}

impl PaletteEntry {
    fn label(&self) -> String {
        match self {
            PaletteEntry::Command { index, .. } => command_list()[*index].label.to_string(),
            PaletteEntry::File(f) => f.display.clone(),
        }
    }

    fn hint(&self) -> &'static str {
        match self {
            PaletteEntry::Command { index, .. } => command_list()[*index].shortcut,
            PaletteEntry::File(_) => "file",
        }
    }

    fn score(&self) -> i64 {
        match self {
            PaletteEntry::Command { score, .. } => *score,
            PaletteEntry::File(f) => f.score,
        }
    }
}

/// What the editor was doing when the app last closed.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct Session {
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    caret: u64,
    #[serde(default)]
    workspace: Option<String>,
}

enum SearchKey {
    Close,
    Next,
    Prev,
    ReplaceNext,
    ReplaceAll,
    Goto,
    OpenResult,
}

enum SearchAction {
    None,
}

/// Small search overlays anchor top-right so they never cover the code,
/// sliding in softly from above.
#[allow(deprecated)]
fn top_right_modal(id: &'static str, t: f32) -> egui::Modal {
    let slide = (1.0 - t) * 12.0;
    let area = egui::Modal::default_area(egui::Id::new(id))
        .anchor(egui::Align2::RIGHT_TOP, [-24.0, 24.0 - slide]);
    egui::Modal::new(egui::Id::new(id)).area(area)
}

/// Centered modal (workspace search) with the same soft entrance.
#[allow(deprecated)]
fn centered_modal(id: &'static str, t: f32) -> egui::Modal {
    let slide = (1.0 - t) * 16.0;
    let area = egui::Modal::default_area(egui::Id::new(id))
        .anchor(egui::Align2::CENTER_CENTER, [0.0, slide]);
    egui::Modal::new(egui::Id::new(id)).area(area)
}

fn faded_backdrop(_theme: &Theme, base_alpha: f32, t: f32) -> Color32 {
    Color32::from_black_alpha((base_alpha * t) as u8)
}

/// One-line file row: parent directory dimmed, filename bright, truncated
/// to fit the available width so rows never wrap into two lines.
fn file_row_text(
    display: &str,
    theme: &Theme,
    selected: bool,
    max_chars: usize,
) -> egui::text::LayoutJob {
    let (parent, name) = match display.rsplit_once('/') {
        Some((p, n)) => (format!("{p}/"), n.to_string()),
        None => (String::new(), display.to_string()),
    };
    let name_chars = name.chars().count();
    let parent_budget = max_chars.saturating_sub(name_chars);
    let parent_short = fit_head(&parent, parent_budget);

    let name_color = if selected { theme.fg } else { theme.fg };
    let mut job = egui::text::LayoutJob::default();
    if !parent_short.is_empty() {
        job.append(
            &parent_short,
            0.0,
            egui::text::TextFormat::simple(theme.font_id(), theme.muted),
        );
    }
    job.append(
        &fit_head(&name, max_chars),
        0.0,
        egui::text::TextFormat::simple(theme.font_id(), name_color),
    );
    job
}

/// A selectable, single-line, truncated row with an accent pill when
/// selected. `width` caps the row (None = all available); `egui::Label`'s
/// truncate guarantees no wrapping at any font size.
fn selectable_row(
    ui: &mut egui::Ui,
    job: egui::text::LayoutJob,
    selected: bool,
    accent_soft: Color32,
    width: Option<f32>,
) -> egui::Response {
    let row_h = ui.spacing().interact_size.y.max(22.0);
    let w = width.unwrap_or_else(|| ui.available_width());
    let start = ui.next_widget_position();
    let full = egui::Rect::from_min_size(start, egui::vec2(w, row_h));
    if selected {
        ui.painter()
            .rect_filled(full.shrink2(egui::vec2(0.0, 2.0)), 6.0, accent_soft);
    }
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::hover());
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(8.0, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| ui.add(egui::Label::new(job).truncate().sense(egui::Sense::click())),
    )
    .inner
}

/// The selection pill color used by list rows (soft accent).
fn row_accent(theme: &Theme) -> Color32 {
    Color32::from_rgba_unmultiplied(theme.accent.r(), theme.accent.g(), theme.accent.b(), 48)
}

/// Keep the tail (the significant end of a path), prefix with an ellipsis.
fn fit_head(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return "…".to_string();
    }
    let keep = max_chars - 1;
    let tail: String = text.chars().skip(count - keep).collect();
    format!("…{tail}")
}

/// Strip Windows' canonical `\\?\` prefix for display purposes. The real
/// path still uses it for filesystem calls.
fn clean_path_display(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\")
        .map(|stripped| stripped.to_string())
        .unwrap_or(text)
}

pub struct Glyph {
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
    search: SearchState,
    palette: PaletteState,
    browser: BrowserState,
    save_as: SaveAsState,
    file_pilot: Option<String>,
    /// Search results cached per query — recomputing the fuzzy rank over the
    /// whole file index every frame was making overlays jank on big projects.
    switcher_cache: Option<(String, Vec<SwitchEntry>)>,
    palette_cache: Option<(String, Vec<PaletteEntry>)>,
    find_cache: Option<(String, Vec<Match>)>,
    /// Test override for where settings/recent live (None → user config dir).
    settings_dir: Option<PathBuf>,
    error: Option<String>,
}

impl Glyph {
    pub fn new(cc: &eframe::CreationContext<'_>, path: Option<PathBuf>) -> Self {
        Self::new_with_config(cc, path, None)
    }

    pub fn new_with_config(
        cc: &eframe::CreationContext<'_>,
        path: Option<PathBuf>,
        settings_dir: Option<PathBuf>,
    ) -> Self {
        #[cfg(not(test))]
        migrate_old_config(settings_dir.as_deref());
        let settings = load_settings(settings_dir.as_deref());
        let size = settings_font_size(&settings);
        let name = ThemeName::parse(&settings.theme).unwrap_or(ThemeName::Everforest);
        let mut theme = Theme::new(name, size);
        theme = theme.with_font_size(size);
        theme.install(&cc.egui_ctx);
        // Ctrl+= / Ctrl+- drive OUR font size; egui's built-in browser-style
        // screen zoom must not double-fire on the same keys.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);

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
            recent: load_recent_in(settings_dir.as_deref()),
            switcher: SwitcherState::default(),
            search: SearchState::default(),
            palette: PaletteState::default(),
            browser: BrowserState::default(),
            save_as: SaveAsState::default(),
            file_pilot: settings.file_pilot.clone(),
            switcher_cache: None,
            palette_cache: None,
            find_cache: None,
            settings_dir: settings_dir.clone(),
            error,
        };
        app.request_highlight(true);
        if let Some(path) = initial_path {
            app.record_open(&path);
        } else {
            // No CLI argument: restore the last session — workspace, file
            // and caret. Silent: no dialogs, no switcher popping up.
            let session = load_session(settings_dir.as_deref());
            if let Some(workspace) = session.workspace.clone() {
                let root = PathBuf::from(&workspace);
                if root.is_dir() {
                    app.set_workspace(root);
                }
            }
            if let Some(file) = session.file.clone() {
                let path = PathBuf::from(&file);
                if path.is_file() {
                    app.open_file(path);
                }
            }
            let caret = session.caret as usize;
            app.editor.goto_char(caret.min(app.buffer.len_chars()));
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

    fn toggle_theme(&mut self, ctx: &egui::Context) {
        let font_size = self.theme.font_size;
        self.theme = Theme::new(self.theme.name.next(), font_size);
        // Fonts don't change with the mood — colors only. Re-running
        // set_fonts would rebuild the atlas under live galleys.
        self.theme.install_colors(ctx);
        // Cached galleys bake in old colors; re-lay-out every visible line.
        editor::clear_galleys(&mut self.editor);
        save_settings(self);
    }

    fn set_font_size(&mut self, ctx: &egui::Context, size: f32) {
        let size = size.clamp(9.0, 28.0);
        if (self.theme.font_size - size).abs() < 0.01 {
            return;
        }
        self.theme = self.theme.with_font_size(size);
        self.theme.install(ctx);
        editor::clear_galleys(&mut self.editor);
        save_settings(self);
    }

    /// Step between the three type presets (Ctrl+= / Ctrl+-).
    fn step_font(&mut self, ctx: &egui::Context, larger: bool) {
        let idx = preset_index(self.theme.font_size);
        let next = if larger {
            (idx + 1).min(FONT_PRESETS.len() - 1)
        } else {
            idx.saturating_sub(1)
        };
        self.set_font_size(ctx, FONT_PRESETS[next].0);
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
                save_session(self);
            }
            Err(e) => self.error = Some(format!("couldn't open {}: {e}", path.display())),
        }
    }

    /// Where file browsing starts: the workspace if set, else the current
    /// file's folder, else home.
    fn browse_root(&self) -> PathBuf {
        self.workspace_root
            .as_ref()
            .filter(|d| d.is_dir())
            .cloned()
            .or_else(|| {
                self.buffer
                    .path()
                    .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                    .filter(|d| d.is_dir())
            })
            .or_else(|| dirs::home_dir())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn open_browser(&mut self, workspace_mode: bool) {
        let dir = self.browse_root();
        self.switcher.open = false;
        self.palette.open = false;
        self.search.close_all();
        self.browser = BrowserState {
            open: true,
            workspace_mode,
            dir,
            entries: Vec::new(),
            selected: 0,
            filter: String::new(),
            focus: true,
        };
        self.load_browser_entries();
    }

    fn load_browser_entries(&mut self) {
        let mut dirs: Vec<BrowseEntry> = Vec::new();
        let mut files: Vec<BrowseEntry> = Vec::new();

        // Quick jump home — always available (except when already there).
        if let Some(home) = dirs::home_dir() {
            if home != self.browser.dir {
                dirs.push(BrowseEntry {
                    name: "~  (home)".into(),
                    path: home,
                    is_dir: true,
                });
            }
        }

        // At a drive root (no parent): list all existing drive letters so
        // other drives are reachable.
        let at_root = self
            .browser
            .dir
            .parent()
            .is_none_or(|p| p == self.browser.dir);
        if at_root {
            for letter in b'C'..=b'Z' {
                let drive = PathBuf::from(format!("{}:\\", letter as char));
                if drive.is_dir() {
                    dirs.push(BrowseEntry {
                        name: format!("{} (drive)", drive.display()),
                        path: drive,
                        is_dir: true,
                    });
                }
            }
        } else if let Some(parent) = self.browser.dir.parent().map(|p| p.to_path_buf()) {
            dirs.push(BrowseEntry {
                name: "..".into(),
                path: parent,
                is_dir: true,
            });
        }

        if let Ok(read) = std::fs::read_dir(&self.browser.dir) {
            for entry in read.flatten() {
                let path = entry.path();
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                let item = BrowseEntry { name, path, is_dir };
                if is_dir {
                    dirs.push(item);
                } else {
                    files.push(item);
                }
            }
        }
        dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        // Keep home and ".." pinned above the sorted rest.
        self.browser.entries = dirs;
        self.browser.entries.append(&mut files);
        self.browser.selected = 0;
    }

    /// The visible (filter-applied) browser rows, owned. When the filter
    /// itself names an existing directory (absolute path or `~`-anchored),
    /// a synthetic "go to" row is offered first.
    ///
    /// Presentation rules:
    /// - Workspace mode lists only folders — files are unpickable noise there.
    /// - Dot-entries (`.cargo`, `.gitignore`, …) stay hidden for an empty
    ///   filter, and appear once you start typing, so configs stay reachable.
    fn browser_entries(&self) -> Vec<BrowseEntry> {
        let filter = self.browser.filter.to_lowercase();
        let filtering = !filter.is_empty();
        let mut out: Vec<BrowseEntry> = self
            .browser
            .entries
            .iter()
            .filter(|entry| {
                if self.browser.workspace_mode && !entry.is_dir {
                    return false;
                }
                // ".." is handled separately below: it must stay visible
                // under any filter, without stealing the top selection.
                if entry.name == ".." {
                    return false;
                }
                let is_hidden = entry.name.starts_with('.');
                if is_hidden && !filtering {
                    return false;
                }
                !filtering || entry.name.to_lowercase().contains(&filter)
            })
            .cloned()
            .collect();

        // The way back out: pinned first normally, pushed to the end while
        // filtering so Enter picks the actual match.
        if let Some(parent) = self
            .browser
            .entries
            .iter()
            .find(|entry| entry.name == "..")
            .cloned()
        {
            if filtering {
                out.push(parent);
            } else {
                out.insert(0, parent);
            }
        }

        if let Some(target) = self.browser_path_target() {
            out.insert(
                0,
                BrowseEntry {
                    name: format!("go to  {}", target.display()),
                    path: target,
                    is_dir: true,
                },
            );
        }
        out
    }

    /// An existing directory spelled out in the filter (`C:\…`, `~\…`, `~`).
    fn browser_path_target(&self) -> Option<PathBuf> {
        let raw = self.browser.filter.trim();
        if raw.is_empty() {
            return None;
        }
        let home = dirs::home_dir()?;
        let target = if raw == "~" {
            home
        } else if raw.starts_with("~\\") || raw.starts_with("~/") {
            home.join(&raw[2..])
        } else {
            let as_path = PathBuf::from(raw);
            if !as_path.is_absolute() {
                return None;
            }
            as_path
        };
        let target = target.canonicalize().unwrap_or(target);
        if target.is_dir() {
            Some(target)
        } else {
            None
        }
    }

    /// Browser navigation. Returns Some((path, as_workspace)) when a choice
    /// was made.
    fn update_browser(&mut self, ui: &mut egui::Ui) -> Option<(PathBuf, bool)> {
        if !self.browser.open {
            return None;
        }
        let entries: Vec<BrowseEntry> = self.browser_entries();
        let count = entries.len();
        self.browser.selected = if count == 0 {
            0
        } else {
            self.browser.selected.min(count - 1)
        };

        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.browser.open = false;
            return None;
        }
        let down = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown));
        let up = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp));
        let right = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight));
        let left = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft));
        let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let ctrl_enter = ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Enter));
        let back = ui.input(|i| i.key_pressed(Key::Backspace));

        if down && count > 0 {
            self.browser.selected = (self.browser.selected + 1) % count;
        }
        if up && count > 0 {
            self.browser.selected = (self.browser.selected + count - 1) % count;
        }

        // ← goes up a level, like a file manager. Backspace too, but only
        // when the filter is empty (otherwise it's text editing).
        if left || (back && self.browser.filter.is_empty()) {
            if let Some(parent) = self.browser.dir.parent().map(|p| p.to_path_buf()) {
                if parent != self.browser.dir {
                    self.browser.dir = parent;
                    self.browser.filter.clear();
                    self.load_browser_entries();
                }
            }
            return None;
        }

        let chosen = entries.get(self.browser.selected).cloned();
        let Some(chosen) = chosen else {
            return None;
        };

        // → always steps into a directory.
        if right && chosen.is_dir {
            self.browser.dir = chosen.path.clone();
            self.browser.filter.clear();
            self.load_browser_entries();
            return None;
        }

        if enter {
            if self.browser.workspace_mode && chosen.is_dir && chosen.name != ".." {
                let dir = chosen.path.clone();
                self.browser.open = false;
                self.set_workspace(dir);
                self.open_switcher();
                return None;
            }
            if chosen.is_dir {
                self.browser.dir = chosen.path.clone();
                self.browser.filter.clear();
                self.load_browser_entries();
                return None;
            }
            let path = chosen.path.clone();
            self.browser.open = false;
            return Some((path, false));
        }

        // Ctrl+Enter: accept the *current* directory as the workspace.
        if ctrl_enter && self.browser.workspace_mode {
            let dir = self.browser.dir.clone();
            self.browser.open = false;
            self.set_workspace(dir);
            self.open_switcher();
        }
        None
    }

    #[allow(deprecated)]
    fn show_browser(&mut self, ctx: &egui::Context) {
        if !self.browser.open {
            return;
        }
        let entries: Vec<BrowseEntry> = self.browser_entries();
        self.browser.selected = if entries.is_empty() {
            0
        } else {
            self.browser.selected.min(entries.len() - 1)
        };
        let focus = self.browser.focus;
        self.browser.focus = false;
        let title = if self.browser.workspace_mode {
            "Open workspace"
        } else {
            "Open file"
        };
        let dir_display = clean_path_display(&self.browser.dir);
        let mut clicked: Option<usize> = None;

        let frame = self.theme.modal_frame();
        centered_modal("glyph-browser", 1.0)
            .backdrop_color(faded_backdrop(&self.theme, 150.0, 1.0))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(620.0);
                ui.label(egui::RichText::new(title).small().color(self.theme.muted));
                ui.add_space(2.0);
                ui.label(
                    egui::RichText::new(&dir_display)
                        .small()
                        .color(self.theme.muted),
                );
                ui.add_space(8.0);
                Self::labeled_input(
                    ui,
                    &self.theme,
                    "glyph-browser-filter",
                    &mut self.browser.filter,
                    "Filter…",
                    focus,
                );
                ui.add_space(8.0);
                if entries.is_empty() {
                    ui.label(egui::RichText::new("Empty").color(self.theme.muted));
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .show(ui, |ui| {
                            for (index, entry) in entries.iter().enumerate() {
                                let selected = index == self.browser.selected;
                                let mut name = entry.name.clone();
                                if entry.is_dir {
                                    name.push('/');
                                }
                                let color = if entry.is_dir {
                                    self.theme.fg
                                } else {
                                    self.theme.muted
                                };
                                let response = ui.selectable_label(
                                    selected,
                                    egui::RichText::new(name)
                                        .font(self.theme.font_id())
                                        .color(if selected { self.theme.accent } else { color }),
                                );
                                if response.clicked() {
                                    clicked = Some(index);
                                }
                            }
                        });
                }
                ui.add_space(8.0);
                let footer = if self.browser.workspace_mode {
                    "↑↓ select   → enter dir   ← up   ↵ open/set   ⌃↵ set this dir   esc close"
                } else {
                    "↑↓ select   → enter dir   ← up   ↵ open    esc close"
                };
                ui.label(egui::RichText::new(footer).small().color(self.theme.muted));
            });

        if let Some(index) = clicked {
            // Click = same as Enter on that row.
            self.browser.selected = index;
            let chosen = self.browser_entries().get(index).cloned();
            if let Some(entry) = chosen {
                if entry.is_dir {
                    self.browser.dir = entry.path;
                    self.load_browser_entries();
                } else {
                    let path = entry.path;
                    self.browser.open = false;
                    self.open_file(path);
                }
            }
        }
    }

    /// Start indexing a workspace silently (restore, or via pick_workspace).
    fn set_workspace(&mut self, root: PathBuf) {
        self.workspace_root = Some(root.clone());
        self.workspace = None;
        self.workspace_error = None;
        self.workspace_worker.scan(root);
        save_session(self);
    }

    fn open_switcher(&mut self) {
        self.switcher.open = true;
        self.switcher.query.clear();
        self.switcher.selected = 0;
        self.switcher.focus_query = true;
    }

    // ---- command palette ----------------------------------------------------

    fn open_palette(&mut self) {
        self.switcher.open = false;
        self.search.close_all();
        self.palette.open = true;
        self.palette.query.clear();
        self.palette.selected = 0;
        self.palette.focus = true;
    }

    /// Combined command + file entries for the current palette query.
    /// Cached per query.
    ///
    /// Empty query = commands only: a palette is for actions, not a file
    /// dump. Files join once you start typing.
    fn palette_entries(&mut self) -> Vec<PaletteEntry> {
        let q = self.palette.query.trim().to_string();
        if let Some((cached_q, cached)) = &self.palette_cache {
            if *cached_q == q {
                return cached.clone();
            }
        }

        let mut entries: Vec<PaletteEntry> = command_list()
            .iter()
            .enumerate()
            .filter_map(|(index, command)| {
                glyph_core::workspace::fuzzy_score(command.label, &q)
                    .map(|score| PaletteEntry::Command { index, score })
            })
            .collect();
        if !q.is_empty() {
            if let Some(index) = self.workspace.as_ref() {
                for file in index.search(&q, &self.recent, unix_now(), SWITCHER_LIMIT) {
                    entries.push(PaletteEntry::File(file));
                }
            }
        }
        if q.is_empty() {
            // All commands, fixed order.
            entries.sort_by_key(|entry| match entry {
                PaletteEntry::Command { index, .. } => *index as i64,
                PaletteEntry::File(_) => -1,
            });
        } else {
            entries.sort_by(|a, b| {
                b.score()
                    .cmp(&a.score())
                    .then_with(|| a.label().cmp(&b.label()))
            });
            entries.truncate(SWITCHER_LIMIT.max(8));
        }
        self.palette_cache = Some((q, entries.clone()));
        entries
    }

    /// Handle palette navigation. Returns true when a command/file was run.
    fn update_palette(&mut self, ui: &mut egui::Ui) -> bool {
        if !self.palette.open {
            return false;
        }
        let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        if escape {
            ui.input_mut(|i| {
                let modifiers = i.modifiers;
                i.consume_key(modifiers, Key::Escape)
            });
            self.palette.open = false;
            return false;
        }
        let down = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown));
        let up = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp));
        let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));

        let count = self.palette_entries().len();
        self.palette.selected = if count == 0 {
            0
        } else {
            self.palette.selected.min(count - 1)
        };
        if down && count > 0 {
            self.palette.selected = (self.palette.selected + 1) % count;
        }
        if up && count > 0 {
            self.palette.selected = (self.palette.selected + count - 1) % count;
        }
        if !enter || count == 0 {
            return false;
        }
        self.palette.open = false;
        match self.palette_entries().get(self.palette.selected) {
            Some(PaletteEntry::Command { index, .. }) => {
                let command = &command_list()[*index];
                let run = command.run;
                run(self, ui.ctx());
                true
            }
            Some(PaletteEntry::File(file)) => {
                let path = file.path.clone();
                self.open_file(path);
                true
            }
            None => false,
        }
    }

    #[allow(deprecated)]
    fn show_palette(&mut self, ctx: &egui::Context) {
        if !self.palette.open {
            return;
        }
        let entries = self.palette_entries();
        self.palette.selected = if entries.is_empty() {
            0
        } else {
            self.palette.selected.min(entries.len() - 1)
        };
        let focus = self.palette.focus;
        self.palette.focus = false;
        let t = self.palette_anim_t();
        let mut clicked: Option<usize> = None;

        let frame = self.theme.modal_frame();
        centered_modal("glyph-palette", t)
            .backdrop_color(faded_backdrop(&self.theme, 150.0, t))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(620.0);
                ui.label(
                    egui::RichText::new("Command palette")
                        .small()
                        .color(self.theme.muted),
                );
                ui.add_space(8.0);
                Self::labeled_input(
                    ui,
                    &self.theme,
                    "glyph-palette-query",
                    &mut self.palette.query,
                    "Type a command or file name…",
                    focus,
                );
                ui.add_space(8.0);
                if entries.is_empty() {
                    ui.label(
                        egui::RichText::new("No matching commands or files")
                            .color(self.theme.muted),
                    );
                } else {
                    let accent_soft = row_accent(&self.theme);
                    let small_font = egui::FontId::monospace(12.0);
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .show(ui, |ui| {
                            for (index, entry) in entries.iter().enumerate() {
                                let selected = index == self.palette.selected;
                                let mut row_clicked = false;
                                ui.horizontal(|ui| {
                                    // Reserve the hint's width; the label gets
                                    // everything else and truncates to fit.
                                    let hint_text = entry.hint();
                                    let hint_w = ui
                                        .fonts_mut(|f| {
                                            f.layout_no_wrap(
                                                hint_text.to_string(),
                                                small_font.clone(),
                                                self.theme.muted,
                                            )
                                        })
                                        .size()
                                        .x;
                                    let char_w =
                                        ui.fonts_mut(|f| f.glyph_width(&self.theme.font_id(), 'M'));
                                    let avail = (ui.available_width() - hint_w - 18.0).max(60.0);
                                    let budget = ((avail / char_w).floor() as usize).max(12);
                                    let job = match entry {
                                        PaletteEntry::Command { .. } => {
                                            let mut job = egui::text::LayoutJob::default();
                                            job.append(
                                                &entry.label(),
                                                0.0,
                                                egui::text::TextFormat::simple(
                                                    self.theme.font_id(),
                                                    self.theme.fg,
                                                ),
                                            );
                                            job
                                        }
                                        PaletteEntry::File(file) => file_row_text(
                                            &file.display,
                                            &self.theme,
                                            selected,
                                            budget,
                                        ),
                                    };
                                    let response =
                                        selectable_row(ui, job, selected, accent_soft, Some(avail));
                                    if response.clicked() {
                                        row_clicked = true;
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new(hint_text)
                                                    .small()
                                                    .color(self.theme.muted),
                                            );
                                        },
                                    );
                                });
                                if row_clicked {
                                    clicked = Some(index);
                                }
                            }
                        });
                }
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("↑↓ select   ↵ run    esc close")
                        .small()
                        .color(self.theme.muted),
                );
            });

        if let Some(index) = clicked {
            self.palette.selected = index;
            self.palette.open = false;
            self.run_selected_palette_entry(ctx);
        }
    }

    /// Execute the currently selected palette entry (Enter or click).
    fn run_selected_palette_entry(&mut self, ctx: &egui::Context) {
        enum PaletteAction {
            Run(fn(&mut Glyph, &egui::Context)),
            Open(PathBuf),
        }
        let entries = self.palette_entries();
        let Some(entry) = entries.get(self.palette.selected) else {
            return;
        };
        let action = match entry {
            PaletteEntry::Command { index, .. } => PaletteAction::Run(command_list()[*index].run),
            PaletteEntry::File(file) => PaletteAction::Open(file.path.clone()),
        };
        self.palette.open = false;
        match action {
            PaletteAction::Run(run) => run(self, ctx),
            PaletteAction::Open(path) => self.open_file(path),
        }
    }

    fn palette_anim_t(&self) -> f32 {
        1.0 // the palette opens on demand; entrance handled like search overlays
    }

    // ---- search overlays ----------------------------------------------------

    /// The active find matches, recomputed per frame while an overlay is open.
    fn find_matches(&mut self) -> Vec<Match> {
        if !(self.search.find_open || self.search.replace_open) {
            return Vec::new();
        }
        let query = self.search.query.clone();
        if let Some((cached_q, cached)) = &self.find_cache {
            if *cached_q == query {
                return cached.clone();
            }
        }
        let matches = search::find_all(
            &self.buffer.text(),
            &self.search.query,
            SearchOptions::default(),
        );
        self.find_cache = Some((query, matches.clone()));
        matches
    }

    fn find_markers(&mut self) -> Vec<FindMarker> {
        if !(self.search.find_open || self.search.replace_open) {
            return Vec::new();
        }
        self.find_matches()
            .into_iter()
            .enumerate()
            .map(|(i, m)| FindMarker {
                start: m.start,
                len: m.len,
                current: i == self.search.current,
            })
            .collect()
    }

    fn cycle_match(&mut self, forward: bool) {
        let matches = self.find_matches();
        if matches.is_empty() {
            return;
        }
        self.search.current = if forward {
            (self.search.current + 1) % matches.len()
        } else {
            self.search
                .current
                .checked_sub(1)
                .unwrap_or(matches.len() - 1)
        };
        let m = matches[self.search.current];
        self.editor.select_range(m.start, m.start + m.len);
    }

    fn replace_next(&mut self) {
        let matches = self.find_matches();
        let Some(m) = matches.get(self.search.current) else {
            return;
        };
        let replacement = self.search.replacement.clone();
        let _group = self.buffer.edit(m.start, m.start + m.len, &replacement);
        self.highlight.invalidate();
        editor::clear_galleys(&mut self.editor);
        self.editor.goto_char(m.start + replacement.chars().count());
        self.last_edit = Some(Instant::now());
        self.cycle_match(true);
    }

    fn replace_everywhere(&mut self) {
        let text = self.buffer.text();
        let (new_text, count) = search::replace_all(
            &text,
            &self.search.query,
            &self.search.replacement,
            SearchOptions::default(),
        );
        if count == 0 {
            return;
        }
        let caret = self.editor.cursor_head().min(new_text.chars().count());
        self.buffer.edit(0, text.chars().count(), &new_text);
        self.highlight.invalidate();
        editor::clear_galleys(&mut self.editor);
        self.editor.goto_char(caret);
        self.last_edit = Some(Instant::now());
        self.search.close_all();
        self.switcher.open = false;
        self.error = Some(format!("Replaced {count} occurrence(s) — Ctrl+Z undoes"));
    }

    fn parse_goto(&self) -> Option<(usize, usize)> {
        let text = self.search.goto_text.trim();
        if text.is_empty() {
            return None;
        }
        let (line_s, col_s) = text.split_once(':').unwrap_or((text, ""));
        let line: usize = line_s.trim().parse().ok()?;
        let col: usize = col_s.trim().parse().unwrap_or(1);
        let line = line.max(1).min(self.buffer.line_count().max(1));
        let col = col.max(1);
        Some((line - 1, col - 1))
    }

    fn run_ws_search(&mut self) {
        self.search.ws_results.clear();
        self.search.ws_selected = 0;
        let Some(index) = self.workspace.as_ref() else {
            return;
        };
        let query = self.search.ws_query.clone();
        if query.trim().is_empty() {
            return;
        }
        let opts = SearchOptions::default();
        let mut total = 0usize;
        for file in index.files() {
            if total >= WS_SEARCH_MAX_MATCHES {
                break;
            }
            let Ok(metadata) = std::fs::metadata(&file.path) else {
                continue;
            };
            if metadata.len() > WS_SEARCH_MAX_FILE {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&file.path) else {
                continue;
            };
            for m in search::find_all(&text, &query, opts) {
                let snippet = {
                    let raw = text.lines().nth(m.line).unwrap_or("");
                    let trimmed = raw.trim();
                    if trimmed.chars().count() > 120 {
                        format!("{}…", trimmed.chars().take(119).collect::<String>())
                    } else {
                        trimmed.to_string()
                    }
                };
                self.search.ws_results.push(WsMatch {
                    path: file.path.clone(),
                    display: file.display.clone(),
                    line: m.line,
                    col: m.col,
                    snippet,
                });
                total += 1;
                if total >= WS_SEARCH_MAX_MATCHES {
                    break;
                }
            }
        }
    }

    fn update_search(&mut self, ui: &mut egui::Ui) -> SearchAction {
        // Live follow: as the query changes, jump to (and select) its first
        // match so the view scrolls there immediately — Enter is only needed
        // to cycle onward.
        if (self.search.find_open || self.search.replace_open)
            && self.search.followed_query != self.search.query
        {
            self.search.followed_query = self.search.query.clone();
            let matches = self.find_matches();
            if !matches.is_empty() {
                self.search.current = 0;
                let m = matches[0];
                self.editor.select_range(m.start, m.start + m.len);
            }
        }
        let Some(action) = self.handle_search_keys(ui) else {
            return SearchAction::None;
        };
        match action {
            SearchKey::Close => {
                self.search.close_all();
                SearchAction::None
            }
            SearchKey::Next => {
                self.cycle_match(true);
                SearchAction::None
            }
            SearchKey::Prev => {
                self.cycle_match(false);
                SearchAction::None
            }
            SearchKey::ReplaceNext => {
                self.replace_next();
                SearchAction::None
            }
            SearchKey::ReplaceAll => {
                self.replace_everywhere();
                SearchAction::None
            }
            SearchKey::Goto => {
                if let Some((line, col)) = self.parse_goto() {
                    let char_idx = self.buffer.char_of(line, col);
                    self.editor.goto_char(char_idx);
                    self.search.close_all();
                    SearchAction::None
                } else {
                    SearchAction::None
                }
            }
            SearchKey::OpenResult => {
                let picked = self
                    .search
                    .ws_results
                    .get(self.search.ws_selected)
                    .map(|m| (m.path.clone(), m.line, m.col));
                let Some((path, line, col)) = picked else {
                    return SearchAction::None;
                };
                self.search.close_all();
                self.open_file(path);
                let char_idx = self.buffer.char_of(line, col);
                self.editor.goto_char(char_idx);
                SearchAction::None
            }
        }
    }

    fn handle_search_keys(&mut self, ui: &mut egui::Ui) -> Option<SearchKey> {
        if !self.search.any_open() {
            return None;
        }
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        let escape = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            || ui.input_mut(|i| i.consume_key(shift, Key::Escape));
        let next = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let prev = ui.input_mut(|i| i.consume_key(shift, Key::Enter));
        let replace_next = ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Enter));
        let replace_all = ui.input_mut(|i| {
            i.consume_key(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::Enter,
            )
        });

        if escape {
            return Some(SearchKey::Close);
        }
        if self.search.goto_open && next {
            return Some(SearchKey::Goto);
        }
        if self.search.ws_open && next {
            return Some(SearchKey::OpenResult);
        }
        if (self.search.find_open || self.search.replace_open) && replace_all {
            return Some(SearchKey::ReplaceAll);
        }
        if self.search.replace_open && replace_next {
            return Some(SearchKey::ReplaceNext);
        }
        if self.search.find_open && next {
            return Some(SearchKey::Next);
        }
        if self.search.find_open && prev {
            return Some(SearchKey::Prev);
        }
        if prev && self.search.replace_open {
            return Some(SearchKey::Prev);
        }
        None
    }

    fn show_search_overlays(&mut self, ctx: &egui::Context) {
        if self.search.goto_open {
            self.show_goto_overlay(ctx);
        } else if self.search.replace_open {
            self.show_replace_overlay(ctx);
        } else if self.search.find_open {
            self.show_find_overlay(ctx);
        } else if self.search.ws_open {
            self.show_ws_overlay(ctx);
        }
    }

    fn search_frame_body(ui: &mut egui::Ui, theme: &Theme, title: &str, counter: String) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(title).small().color(theme.muted));
            if !counter.is_empty() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(counter).small().color(theme.muted));
                });
            }
        });
        ui.add_space(8.0);
    }

    #[allow(deprecated)] // egui TextEdit ids are still the stable way to focus
    fn labeled_input(
        ui: &mut egui::Ui,
        theme: &Theme,
        id: &str,
        text: &mut String,
        hint: &str,
        focus: bool,
    ) {
        let response = ui.add(
            TextEdit::singleline(text)
                .id(egui::Id::new(id))
                .font(theme.font_id())
                .hint_text(hint)
                .desired_width(f32::INFINITY),
        );
        if focus {
            response.request_focus();
        }
    }

    #[allow(deprecated)]
    fn show_find_overlay(&mut self, ctx: &egui::Context) {
        let matches = self.find_matches();
        let count = matches.len();
        let current = if count == 0 {
            0
        } else {
            self.search.current + 1
        };
        let counter = if count == 0 {
            "No matches".to_string()
        } else {
            format!("{current} of {count}")
        };
        let focus = self.search.focus;
        self.search.focus = false;

        let frame = self.theme.modal_frame();
        top_right_modal("glyph-find", self.search.anim_t())
            .backdrop_color(faded_backdrop(&self.theme, 120.0, self.search.anim_t()))
            .frame(frame)
            .show(ctx, |ui| {
                Self::search_frame_body(ui, &self.theme, "Find", counter);
                Self::labeled_input(
                    ui,
                    &self.theme,
                    "glyph-find-query",
                    &mut self.search.query,
                    "Search in file…",
                    focus,
                );
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("↵ / ⇧↵ next / previous    esc close")
                        .small()
                        .color(self.theme.muted),
                );
            });
    }

    #[allow(deprecated)]
    fn show_replace_overlay(&mut self, ctx: &egui::Context) {
        let matches = self.find_matches();
        let count = matches.len();
        let counter = if count == 0 {
            "No matches".to_string()
        } else {
            format!("{} match(es)", count)
        };
        let focus = self.search.focus;
        self.search.focus = false;

        let frame = self.theme.modal_frame();
        top_right_modal("glyph-replace", self.search.anim_t())
            .backdrop_color(faded_backdrop(&self.theme, 120.0, self.search.anim_t()))
            .frame(frame)
            .show(ctx, |ui| {
                Self::search_frame_body(ui, &self.theme, "Replace", counter);
                Self::labeled_input(
                    ui,
                    &self.theme,
                    "glyph-replace-query",
                    &mut self.search.query,
                    "Search…",
                    focus,
                );
                ui.add_space(4.0);
                Self::labeled_input(
                    ui,
                    &self.theme,
                    "glyph-replace-with",
                    &mut self.search.replacement,
                    "Replace with… (empty deletes)",
                    false,
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Replace next").clicked() {
                        self.replace_next();
                    }
                    if ui.button("Replace all").clicked() {
                        self.replace_everywhere();
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("⌃↵ replace next   ⌃⇧↵ replace all   esc close")
                        .small()
                        .color(self.theme.muted),
                );
            });
    }

    #[allow(deprecated)]
    fn show_goto_overlay(&mut self, ctx: &egui::Context) {
        let focus = self.search.focus;
        self.search.focus = false;
        let frame = self.theme.modal_frame();
        top_right_modal("glyph-goto", self.search.anim_t())
            .backdrop_color(faded_backdrop(&self.theme, 120.0, self.search.anim_t()))
            .frame(frame)
            .show(ctx, |ui| {
                Self::search_frame_body(ui, &self.theme, "Go to line", String::new());
                Self::labeled_input(
                    ui,
                    &self.theme,
                    "glyph-goto-input",
                    &mut self.search.goto_text,
                    "Line number, or line:col (e.g. 42:8)",
                    focus,
                );
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("↵ go    esc close")
                        .small()
                        .color(self.theme.muted),
                );
            });
    }

    #[allow(deprecated)]
    fn show_ws_overlay(&mut self, ctx: &egui::Context) {
        let focus = self.search.focus;
        self.search.focus = false;
        let results = self.search.ws_results.len();
        let counter = if results == 0 {
            String::new()
        } else {
            format!("{results} result(s), capped at {WS_SEARCH_MAX_MATCHES}")
        };
        let frame = self.theme.modal_frame();
        centered_modal("glyph-ws-search", self.search.anim_t())
            .backdrop_color(faded_backdrop(&self.theme, 150.0, self.search.anim_t()))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(640.0);
                ui.label(
                    egui::RichText::new("Search workspace")
                        .small()
                        .color(self.theme.muted),
                );
                ui.add_space(8.0);
                Self::labeled_input(
                    ui,
                    &self.theme,
                    "glyph-ws-query",
                    &mut self.search.ws_query,
                    "Search all files…",
                    focus,
                );
                ui.add_space(8.0);
                if self.workspace.is_none() {
                    ui.label(
                        egui::RichText::new("Open a workspace with Ctrl+Shift+O first")
                            .color(self.theme.muted),
                    );
                } else if results == 0 {
                    ui.label(egui::RichText::new("No results").color(self.theme.muted));
                } else {
                    ui.label(
                        egui::RichText::new(&counter)
                            .small()
                            .color(self.theme.muted),
                    );
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .show(ui, |ui| {
                            for (index, m) in self.search.ws_results.iter().enumerate() {
                                let selected = index == self.search.ws_selected;
                                let label = format!("{}:{}  {}", m.display, m.line + 1, m.snippet);
                                let text = egui::RichText::new(label)
                                    .font(self.theme.font_id())
                                    .color(if selected {
                                        self.theme.fg
                                    } else {
                                        self.theme.muted
                                    });
                                let response = ui.selectable_label(selected, text);
                                if response.clicked() {
                                    self.search.ws_selected = index;
                                    // Opening happens via Enter handling; clicking selects.
                                }
                            }
                        });
                }
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("↑↓ select   ↵ open    esc close")
                        .small()
                        .color(self.theme.muted),
                );
            });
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
        persist_recent_in(self.settings_dir.as_deref(), &self.recent);
    }

    /// Switcher entries, cached per query. Empty query = the workspace's
    /// top-level folders plus recently opened files; a query matches both
    /// folders and files so you can drill down a tree with the keyboard.
    fn switch_entries(&mut self) -> Vec<SwitchEntry> {
        let query = self.switcher.query.clone();
        if let Some((cached_q, cached)) = &self.switcher_cache {
            if *cached_q == query {
                return cached.clone();
            }
        }

        let mut entries: Vec<SwitchEntry> = Vec::new();
        if let Some(index) = self.workspace.as_ref() {
            let trimmed = query.trim();
            if trimmed.is_empty() {
                for dir in index.search_dirs("", 8) {
                    entries.push(SwitchEntry::Dir {
                        display: dir.display,
                        path: dir.path,
                        score: 0,
                    });
                }
                // Recent files first, then nothing else: a focused landing view.
                for recent in &self.recent {
                    if entries.len() >= SWITCHER_LIMIT {
                        break;
                    }
                    if let Some(file) = index.files().iter().find(|f| f.path == recent.path) {
                        entries.push(SwitchEntry::File(FileMatch {
                            path: file.path.clone(),
                            display: file.display.clone(),
                            score: 0,
                        }));
                    }
                }
            } else {
                for dir in index.search_dirs(trimmed, 6) {
                    entries.push(SwitchEntry::Dir {
                        display: dir.display,
                        path: dir.path,
                        score: dir.score,
                    });
                }
                for file in index.search(trimmed, &self.recent, unix_now(), SWITCHER_LIMIT) {
                    entries.push(SwitchEntry::File(file));
                }
                entries.truncate(SWITCHER_LIMIT);
            }
        }
        self.switcher_cache = Some((query, entries.clone()));
        entries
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

        let entries = self.switch_entries();
        if down && !entries.is_empty() {
            self.switcher.selected = (self.switcher.selected + 1).min(entries.len() - 1);
        } else if up {
            self.switcher.selected = self.switcher.selected.saturating_sub(1);
        }
        if enter {
            match entries.get(self.switcher.selected) {
                Some(SwitchEntry::Dir { display, .. }) => {
                    // Drill in: the folder becomes the query prefix.
                    self.switcher.query = display.clone();
                    self.switcher.selected = 0;
                    self.switcher_cache = None;
                }
                Some(SwitchEntry::File(file)) => {
                    return Some(file.path.clone());
                }
                None => {}
            }
        }
        None
    }

    #[allow(deprecated)] // egui Modal/TextEdit currently need stable Id values
    fn show_switcher(&mut self, ctx: &egui::Context) -> Option<PathBuf> {
        if !self.switcher.open {
            return None;
        }
        let entries = self.switch_entries();
        self.switcher.selected = if entries.is_empty() {
            0
        } else {
            self.switcher.selected.min(entries.len() - 1)
        };

        let mut chosen = None;
        let mut drill: Option<String> = None;
        let frame = self.theme.modal_frame();
        egui::Modal::new(egui::Id::new("glyph-file-switcher"))
            .backdrop_color(Color32::from_black_alpha(150))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(590.0);
                let title = match self.workspace_root.as_ref().and_then(|p| p.file_name()) {
                    Some(ws) => format!("Find a file — {}", ws.to_string_lossy()),
                    None => "Find a file".to_string(),
                };
                ui.label(egui::RichText::new(title).small().color(self.theme.muted));
                ui.add_space(8.0);
                let response = ui.add(
                    TextEdit::singleline(&mut self.switcher.query)
                        .id(egui::Id::new("glyph-file-query"))
                        .font(self.theme.font_id())
                        .hint_text("Type to search folders and files…")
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
                } else if entries.is_empty() {
                    ui.label(
                        egui::RichText::new("No matching folders or files").color(self.theme.muted),
                    );
                } else {
                    let accent_soft = row_accent(&self.theme);
                    let char_w = ui.fonts_mut(|f| f.glyph_width(&self.theme.font_id(), 'M'));
                    for (index, entry) in entries.iter().enumerate() {
                        let selected = index == self.switcher.selected;
                        let display = entry.display();
                        let budget = ((ui.available_width() / char_w).floor() as usize)
                            .saturating_sub(4)
                            .max(16);
                        let job = match entry {
                            SwitchEntry::Dir { .. } => {
                                let mut job = egui::text::LayoutJob::default();
                                job.append(
                                    &fit_head(display, budget),
                                    0.0,
                                    egui::text::TextFormat::simple(
                                        self.theme.font_id(),
                                        self.theme.accent,
                                    ),
                                );
                                job
                            }
                            SwitchEntry::File(_) => {
                                file_row_text(display, &self.theme, selected, budget)
                            }
                        };
                        let response = selectable_row(ui, job, selected, accent_soft, None);
                        if response.clicked() {
                            match entry {
                                SwitchEntry::Dir { display, .. } => {
                                    drill = Some(display.clone());
                                }
                                SwitchEntry::File(file) => {
                                    chosen = Some(file.path.clone());
                                }
                            }
                        }
                    }
                }
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("↑↓ select   ↵ open / enter folder   esc close")
                        .small()
                        .color(self.theme.muted),
                );
            });
        if let Some(dir) = drill {
            self.switcher.query = dir;
            self.switcher.selected = 0;
            self.switcher_cache = None;
        }
        chosen
    }

    fn save(&mut self) {
        let Some(path) = self.buffer.path().map(|p| p.to_path_buf()) else {
            self.open_save_as();
            return;
        };
        self.save_to(path);
    }

    fn open_save_as(&mut self) {
        self.switcher.open = false;
        self.palette.open = false;
        self.search.close_all();
        let dir = self.browse_root();
        self.save_as = SaveAsState {
            open: true,
            path: dir.join("untitled.txt").to_string_lossy().into_owned(),
            focus: true,
        };
    }

    fn save_to(&mut self, path: PathBuf) {
        match fs::save_atomic(&path, &self.buffer.text()) {
            Ok(()) => {
                self.buffer.set_path(Some(path.clone()));
                self.buffer.set_clean();
                self.error = None;
                self.record_open(&path);
                self.request_highlight(true);
                save_session(self);
            }
            Err(e) => {
                self.error = Some(format!("couldn't save: {e}"));
            }
        }
    }

    /// Enter on the save-as overlay saves to the typed path.
    fn update_save_as(&mut self, ui: &mut egui::Ui) {
        if !self.save_as.open {
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.save_as.open = false;
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            let path = self.save_as.path.trim().to_string();
            self.save_as.open = false;
            if path.is_empty() {
                return;
            }
            self.save_to(PathBuf::from(path));
        }
    }

    #[allow(deprecated)]
    fn show_save_as(&mut self, ctx: &egui::Context) {
        if !self.save_as.open {
            return;
        }
        let focus = self.save_as.focus;
        self.save_as.focus = false;
        let frame = self.theme.modal_frame();
        top_right_modal("glyph-save-as", 1.0)
            .backdrop_color(faded_backdrop(&self.theme, 120.0, 1.0))
            .frame(frame)
            .show(ctx, |ui| {
                Self::search_frame_body(ui, &self.theme, "Save as", String::new());
                Self::labeled_input(
                    ui,
                    &self.theme,
                    "glyph-save-as-path",
                    &mut self.save_as.path,
                    "Full file path…",
                    focus,
                );
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("↵ save    esc close")
                        .small()
                        .color(self.theme.muted),
                );
            });
    }

    /// Open File Pilot at the relevant directory. Falls back to the standard
    /// install location; the settings file can point elsewhere.
    fn reveal_in_file_pilot(&mut self) {
        let dir = self.browse_root();
        let Some(exe) = self.file_pilot_exe() else {
            self.error = Some("File Pilot not found — set file_pilot in settings.json".into());
            return;
        };
        match std::process::Command::new(&exe).arg(&dir).spawn() {
            Ok(_child) => {
                self.error = None;
            }
            Err(e) => {
                self.error = Some(format!("couldn't launch File Pilot: {e}"));
            }
        }
    }

    fn file_pilot_exe(&self) -> Option<PathBuf> {
        if let Some(configured) = &self.file_pilot {
            let path = PathBuf::from(configured);
            if path.is_file() {
                return Some(path);
            }
        }
        // The test harness must never launch real GUI apps.
        #[cfg(not(test))]
        {
            // Standard File Pilot install locations.
            let candidates = [
                dirs::data_local_dir()
                    .map(|d| d.join("Programs").join("FilePilot").join("FPilot.exe")),
                dirs::data_local_dir()
                    .map(|d| d.join("Programs").join("File Pilot").join("FPilot.exe")),
                dirs::data_local_dir().map(|d| d.join("FilePilot").join("FPilot.exe")),
            ];
            if let Some(found) = candidates.into_iter().flatten().find(|c| c.is_file()) {
                return Some(found);
            }
        }
        None
    }

    fn status_strip(&self, ui: &mut egui::Ui) {
        let (line, col) = self.buffer.line_col(self.editor.cursor.head);
        egui::Panel::bottom("status")
            .exact_size(26.0)
            .frame(
                egui::Frame::NONE
                    .fill(self.theme.bg)
                    .inner_margin(egui::Margin {
                        left: 16,
                        right: 16,
                        top: 0,
                        bottom: 0,
                    }),
            )
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let muted = |s: String| egui::RichText::new(s).small().color(self.theme.muted);

                    ui.label(muted(self.file_label()));
                    if let Some(ws) = self.workspace_root.as_ref().and_then(|p| p.file_name()) {
                        ui.label(muted(format!("· {}", ws.to_string_lossy())));
                    }
                    if self.buffer.dirty() {
                        ui.label(egui::RichText::new("●").small().color(self.theme.accent));
                    }
                    ui.label(muted(format!("Ln {}, Col {}", line + 1, col + 1)));
                    ui.label(muted(format!("{} lines", self.buffer.line_count())));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(muted(format!("{} · glyph 0.6.0", self.theme.name.label())));
                    });
                });
            });
    }
}

#[cfg(test)]
impl Glyph {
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

    #[cfg(test)]
    #[cfg(test)]
    pub(crate) fn selection(&self) -> (usize, usize) {
        self.editor.cursor.range()
    }

    /// Selection endpoints as (line, col) pairs: (anchor, head).
    #[cfg(test)]
    pub(crate) fn selection_line_col(&self) -> ((usize, usize), (usize, usize)) {
        let (a, b) = self.editor.cursor.range();
        (self.buffer.line_col(a), self.buffer.line_col(b))
    }

    /// Replace the find query (test hook for live-follow).
    pub(crate) fn set_find_query(&mut self, query: &str) {
        self.search.query = query.to_string();
        self.search.followed_query.clear();
    }

    pub(crate) fn palette_open(&self) -> bool {
        self.palette.open
    }

    pub(crate) fn palette_results(&mut self) -> Vec<String> {
        self.palette_entries()
            .into_iter()
            .map(|e| e.label())
            .collect()
    }

    pub(crate) fn save_session_for_test(&mut self) {
        save_session(self);
    }

    pub(crate) fn browser_open(&self) -> bool {
        self.browser.open
    }

    pub(crate) fn find_open(&self) -> bool {
        self.search.find_open
    }

    pub(crate) fn browser_dir_display(&self) -> String {
        self.browser.dir.display().to_string()
    }

    pub(crate) fn browser_visible_names(&self) -> Vec<String> {
        self.browser_entries()
            .into_iter()
            .map(|entry| entry.name)
            .collect()
    }

    pub(crate) fn save_as_open(&self) -> bool {
        self.save_as.open
    }

    pub(crate) fn set_save_as_path(&mut self, path: &str) {
        self.save_as.path = path.to_string();
    }

    pub(crate) fn set_browser_filter(&mut self, filter: &str) {
        self.browser.filter = filter.to_string();
        self.browser.selected = 0;
    }

    pub(crate) fn run_reveal_command(&mut self) {
        self.reveal_in_file_pilot();
    }

    pub(crate) fn error_text(&self) -> Option<String> {
        self.error.clone()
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

    pub(crate) fn theme_name(&self) -> ThemeName {
        self.theme.name
    }

    pub(crate) fn font_size(&self) -> f32 {
        self.theme.font_size
    }

    pub(crate) fn start_workspace_for_test(&mut self, root: PathBuf) {
        self.set_workspace(root);
        self.open_switcher();
    }

    pub(crate) fn workspace_ready(&self) -> bool {
        self.workspace.is_some()
    }

    pub(crate) fn switcher_open(&self) -> bool {
        self.switcher.open
    }

    pub(crate) fn switcher_results(&mut self) -> Vec<String> {
        self.switch_entries()
            .into_iter()
            .map(|entry| entry.display().to_string())
            .collect()
    }

    pub(crate) fn current_path(&self) -> Option<PathBuf> {
        self.buffer.path().map(Path::to_path_buf)
    }
}

impl eframe::App for Glyph {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        // Theme & font-size controls. `+` is Shift+= on most layouts, so
        // accept both for zoom-in, and plain/shifted `-` for zoom-out.
        let zoom_in = ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Equals))
            || ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Plus));
        let zoom_out = ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Minus))
            || ui.input_mut(|i| {
                i.consume_key(
                    Modifiers {
                        ctrl: true,
                        shift: true,
                        ..Modifiers::NONE
                    },
                    Key::Minus,
                )
            });
        if zoom_in {
            self.step_font(ui.ctx(), true);
        }
        if zoom_out {
            self.step_font(ui.ctx(), false);
        }
        if ui.input_mut(|i| {
            i.consume_key(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::D,
            )
        }) {
            self.toggle_theme(ui.ctx());
        }

        // Search overlay shortcuts: consumed so the editor never sees them.
        // Any overlay replaces any other (including the file switcher).
        // Specific combos first: consume_key matches modifiers logically,
        // so Ctrl+Shift+F must be tested before Ctrl+F.
        let modifiers = ui.input(|i| i.modifiers);
        let shift_ctrl = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::NONE
        };
        if modifiers.ctrl && modifiers.shift {
            if ui.input_mut(|i| i.consume_key(shift_ctrl, Key::F)) {
                self.switcher.open = false;
                self.search.open_ws();
            }
        } else if modifiers.ctrl && !modifiers.shift {
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F)) {
                self.switcher.open = false;
                self.search.open_find();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::H)) {
                self.switcher.open = false;
                self.search.open_replace();
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::G)) {
                self.switcher.open = false;
                self.search.open_goto();
            }
        }
        if ui.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(Key::O)) {
            self.open_browser(true);
        }
        // App-level shortcuts (the editor ignores them via the ctrl guard).
        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(Key::S)) {
            self.save();
        }
        if ui.input(|i| i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(Key::O)) {
            self.open_browser(false);
        }
        if !self.switcher.open
            && !self.search.any_open()
            && !self.palette.open
            && !self.browser.open
            && !self.save_as.open
            && ui.input(|i| i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(Key::P))
        {
            self.open_switcher();
        }
        // Command palette: checked before the lenient Ctrl+P arm so
        // Ctrl+Shift+P is never swallowed by it.
        {
            let mods = ui.input(|i| i.modifiers);
            if mods.ctrl && mods.shift {
                if ui.input_mut(|i| i.consume_key(shift_ctrl, Key::P)) {
                    self.open_palette();
                }
            }
        }

        // Workspace search debounce: (re)run once typing pauses.
        if self.search.ws_open {
            if self.search.ws_seen != self.search.ws_query {
                self.search.ws_seen = self.search.ws_query.clone();
                self.search.ws_debounce = Some(Instant::now());
            }
            if self
                .search
                .ws_debounce
                .is_some_and(|t| t.elapsed() >= WS_SEARCH_DEBOUNCE)
            {
                self.search.ws_debounce = None;
                self.run_ws_search();
            }
        }

        self.update_search(ui);
        self.update_palette(ui);

        if let Some(result) = self.workspace_worker.poll() {
            match result {
                Ok(index) => {
                    self.workspace_root = Some(index.root().to_path_buf());
                    self.workspace = Some(index);
                    self.workspace_error = None;
                    self.switcher.selected = 0;
                    // Fresh index — any cached file results are stale.
                    self.switcher_cache = None;
                    self.palette_cache = None;
                }
                Err(error) => self.workspace_error = Some(error),
            }
        }

        if let Some(path) = self.update_switcher_keys(ui) {
            self.switcher.open = false;
            self.open_file(path);
        }
        if let Some((path, workspace)) = self.update_browser(ui) {
            if workspace {
                self.set_workspace(path);
                self.open_switcher();
            } else {
                self.open_file(path);
            }
        }
        self.update_save_as(ui);

        self.status_strip(ui);
        let overlay_open = self.switcher.open
            || self.palette.open
            || self.browser.open
            || self.save_as.open
            || self.search.any_open();
        let find_markers = self.find_markers();

        let interaction = egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.theme.bg))
            .show(ui, |ui| {
                editor::show(
                    &mut self.editor,
                    &mut self.buffer,
                    ui,
                    &self.theme,
                    &mut self.highlight.spans,
                    !overlay_open,
                    &find_markers,
                )
            })
            .inner;

        if !interaction.edits.is_empty() {
            self.last_edit = Some(Instant::now());
            self.highlight.invalidate();
            self.find_cache = None; // the text changed; matches move
        }

        // Debounced rehighlight after typing pauses.
        if self
            .last_edit
            .is_some_and(|t| t.elapsed() >= HIGHLIGHT_DEBOUNCE)
        {
            self.last_edit = None;
            self.request_highlight(false);
            save_session(self); // caret may have moved while typing
        }

        // Fresh spans from the worker?
        if self.highlight.poll() {
            editor::clear_galleys(&mut self.editor);
        }

        if let Some(path) = self.show_switcher(ui.ctx()) {
            self.switcher.open = false;
            self.open_file(path);
        }
        self.show_search_overlays(ui.ctx());
        self.show_palette(ui.ctx());
        self.show_browser(ui.ctx());
        self.show_save_as(ui.ctx());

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

/// One-time migration: the app used to be called "hush". If the new config
/// dir doesn't exist but the old one does, copy the files across so theme,
/// session and recent files survive the rename.
#[cfg(not(test))]
fn migrate_old_config(settings_dir: Option<&Path>) {
    if settings_dir.is_some() {
        return; // tests/harness manage their own dirs
    }
    let Some(config_dir) = dirs::config_dir() else {
        return;
    };
    let new_root = config_dir.join("glyph");
    if new_root.exists() {
        return;
    }
    let old_root = config_dir.join("hush");
    if !old_root.is_dir() {
        return;
    }
    if std::fs::create_dir_all(&new_root).is_err() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(&old_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let _ = std::fs::copy(&path, new_root.join(entry.file_name()));
            }
        }
    }
}

/// Where settings.json / recent.json live: the test-provided dir, else the
/// user's config dir. `None` config dir (e.g. portable oddities) disables
/// persistence entirely rather than failing.
fn config_root(settings_dir: Option<&Path>) -> Option<PathBuf> {
    settings_dir
        .map(|d| d.to_path_buf())
        .or_else(|| dirs::config_dir().map(|d| d.join("glyph")))
}

fn load_settings(settings_dir: Option<&Path>) -> Settings {
    let Some(root) = config_root(settings_dir) else {
        return Settings::default();
    };
    let Ok(bytes) = std::fs::read(root.join("settings.json")) else {
        return Settings::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save_settings(app: &Glyph) {
    let Some(root) = config_root(app.settings_dir.as_deref()) else {
        return;
    };
    let settings = Settings {
        theme: app.theme.name.as_str().to_string(),
        font_size: app.theme.font_size,
        file_pilot: app.file_pilot.clone(),
    };
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    if let Ok(json) = serde_json::to_string_pretty(&settings) {
        let _ = fs::save_atomic(&root.join("settings.json"), &json);
    }
}

fn load_session(settings_dir: Option<&Path>) -> Session {
    let Some(root) = config_root(settings_dir) else {
        return Session::default();
    };
    let Ok(bytes) = std::fs::read(root.join("session.json")) else {
        return Session::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save_session(app: &Glyph) {
    let Some(root) = config_root(app.settings_dir.as_deref()) else {
        return;
    };
    let session = Session {
        file: app.buffer.path().map(|p| p.to_string_lossy().into_owned()),
        caret: app.editor.cursor_head() as u64,
        workspace: app
            .workspace_root
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned()),
    };
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    if let Ok(json) = serde_json::to_string_pretty(&session) {
        let _ = fs::save_atomic(&root.join("session.json"), &json);
    }
}

fn load_recent_in(settings_dir: Option<&Path>) -> Vec<RecentEntry> {
    let Some(root) = config_root(settings_dir) else {
        return Vec::new();
    };
    let Ok(bytes) = std::fs::read(root.join("recent.json")) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn persist_recent_in(settings_dir: Option<&Path>, recent: &[RecentEntry]) {
    let Some(root) = config_root(settings_dir) else {
        return;
    };
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    if let Ok(json) = serde_json::to_string_pretty(recent) {
        let _ = fs::save_atomic(&root.join("recent.json"), &json);
    }
}
