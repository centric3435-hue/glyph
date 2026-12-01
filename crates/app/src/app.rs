//! The app: one text surface + a whisper-thin status strip. Nothing else.

use crate::check_worker::{CheckRequest, CheckWorker};
use crate::editor::{self, EditorState, FindMarker};
use crate::highlight_worker::HighlightHandle;
use crate::index_worker::{IndexEvent, IndexWorker};
use crate::ipc::IpcMessage;
use crate::lsp::{
    self, Language, LspEvent, LspLocation, LspManager, LspPosition, LspResult, RequestContext,
    RequestKind,
};
use crate::project_worker::ProjectWorker;
use crate::save_worker::SaveHandle;
use crate::terminal::TerminalState;
use crate::theme::{Theme, ThemeName};
use crate::workspace_watcher::WorkspaceWatcher;
use crate::workspace_worker::WorkspaceWorker;
use eframe::egui::{self, Color32, Key, Modifiers, TextEdit};
use glyph_core::buffer::Buffer;
use glyph_core::diagnostics::{Diagnostic, Severity};
use glyph_core::fs;
use glyph_core::global_index::GlobalIndex;
use glyph_core::highlight::lang_for_path;
#[cfg(test)]
use glyph_core::highlight::{Span, Style};
use glyph_core::search::{self, Match, SearchOptions};
use glyph_core::workspace::{FileMatch, RecentEntry, WorkspaceIndex};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HIGHLIGHT_DEBOUNCE: Duration = Duration::from_millis(150);
const AUTOSAVE_DEBOUNCE: Duration = Duration::from_millis(500);
const RECENT_LIMIT: usize = 200;
const SWITCHER_LIMIT: usize = 12;
const FINDER_LIMIT: usize = 14;
const FINDER_BROWSE_LIMIT: usize = 2000;
const WORKSPACE_HISTORY: usize = 12;
const WS_SEARCH_MAX_MATCHES: usize = 200;
const WS_SEARCH_MAX_FILE: u64 = 2 * 1024 * 1024;
const WS_SEARCH_DEBOUNCE: Duration = Duration::from_millis(200);
const LSP_TIMEOUT: Duration = Duration::from_secs(30);
const LSP_IDLE: Duration = Duration::from_secs(10 * 60);
const LSP_MAX_CHARS: usize = 1_000_000;
const OVERLAY_ANIM: f32 = 0.12; // seconds; soft fade + slide
/// How often the all-drive Ctrl+O cache may be rebuilt in the background.
/// The cached results stay visible during a refresh.
#[cfg(not(test))]
const GLOBAL_INDEX_MAX_AGE: Duration = Duration::from_secs(2 * 60);
/// Project folders can appear or disappear at any moment; refresh the
/// (cheap, depth-bounded) project scan when a picker opens.
const PROJECT_SCAN_MAX_AGE: Duration = Duration::from_secs(2);
/// Don't queue a workspace rescan for every repeated keystroke around Ctrl+P.
const WORKSPACE_REFRESH_GAP: Duration = Duration::from_millis(500);

/// Three deliberate type sizes — no fiddly 27-step zoom. Large is the
/// default: code should feel comfortable, not cramped.
const FONT_PRESETS: [(f32, &str); 3] = [(14.0, "Small"), (17.0, "Medium"), (20.0, "Large")];
const DEFAULT_FONT_SIZE: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Action {
    Save,
    SaveAs,
    Find,
    Replace,
    Goto,
    WorkspaceSearch,
    ProjectFiles,
    OpenAnywhere,
    Recent,
    Palette,
    Settings,
    NewFile,
    NewFolder,
    Rename,
    Terminal,
    Check,
    WordWrap,
    Theme,
    Definition,
    References,
    Hover,
    Completion,
    Quit,
}

const ACTIONS: [Action; 23] = [
    Action::Save,
    Action::SaveAs,
    Action::Find,
    Action::Replace,
    Action::Goto,
    Action::WorkspaceSearch,
    Action::ProjectFiles,
    Action::OpenAnywhere,
    Action::Recent,
    Action::Palette,
    Action::Settings,
    Action::NewFile,
    Action::NewFolder,
    Action::Rename,
    Action::Terminal,
    Action::Check,
    Action::WordWrap,
    Action::Theme,
    Action::Definition,
    Action::References,
    Action::Hover,
    Action::Completion,
    Action::Quit,
];

impl Action {
    fn id(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::SaveAs => "save_as",
            Self::Find => "find",
            Self::Replace => "replace",
            Self::Goto => "goto",
            Self::WorkspaceSearch => "workspace_search",
            Self::ProjectFiles => "project_files",
            Self::OpenAnywhere => "open_anywhere",
            Self::Recent => "recent",
            Self::Palette => "palette",
            Self::Settings => "settings",
            Self::NewFile => "new_file",
            Self::NewFolder => "new_folder",
            Self::Rename => "rename",
            Self::Terminal => "terminal",
            Self::Check => "check",
            Self::WordWrap => "word_wrap",
            Self::Theme => "theme",
            Self::Definition => "definition",
            Self::References => "references",
            Self::Hover => "hover",
            Self::Completion => "completion",
            Self::Quit => "quit",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Save => "Save now",
            Self::SaveAs => "Save as…",
            Self::Find => "Find in file",
            Self::Replace => "Replace in file",
            Self::Goto => "Go to line",
            Self::WorkspaceSearch => "Search workspace",
            Self::ProjectFiles => "Search project files",
            Self::OpenAnywhere => "Find file or folder anywhere",
            Self::Recent => "Recent projects",
            Self::Palette => "Command palette",
            Self::Settings => "Settings",
            Self::NewFile => "New file",
            Self::NewFolder => "New folder",
            Self::Rename => "Rename current file",
            Self::Terminal => "Toggle terminal",
            Self::Check => "Toggle problems",
            Self::WordWrap => "Toggle word wrap",
            Self::Theme => "Toggle theme",
            Self::Definition => "Go to definition",
            Self::References => "Find references",
            Self::Hover => "Hover information",
            Self::Completion => "Complete at caret",
            Self::Quit => "Quit glyph",
        }
    }

    fn default_combo(self) -> KeyCombo {
        let combo = |ctrl, shift, alt, key| KeyCombo {
            key,
            ctrl,
            shift,
            alt,
        };
        match self {
            Self::Save => combo(true, false, false, Key::S),
            Self::SaveAs => combo(true, true, false, Key::S),
            Self::Find => combo(true, false, false, Key::F),
            Self::Replace => combo(true, false, false, Key::H),
            Self::Goto => combo(true, false, false, Key::G),
            Self::WorkspaceSearch => combo(true, true, false, Key::F),
            Self::ProjectFiles => combo(true, false, false, Key::P),
            Self::OpenAnywhere => combo(true, false, false, Key::O),
            Self::Recent => combo(true, false, false, Key::R),
            Self::Palette => combo(true, true, false, Key::P),
            Self::Settings => combo(true, true, false, Key::Comma),
            Self::NewFile => combo(true, false, false, Key::N),
            Self::NewFolder => combo(true, true, false, Key::N),
            Self::Rename => combo(false, false, false, Key::F2),
            Self::Terminal => combo(true, false, false, Key::T),
            Self::Check => combo(true, true, false, Key::E),
            Self::WordWrap => combo(false, false, true, Key::Z),
            Self::Theme => combo(true, true, false, Key::D),
            Self::Definition => combo(false, false, false, Key::F12),
            Self::References => combo(false, true, false, Key::F12),
            Self::Hover => combo(true, false, false, Key::K),
            Self::Completion => combo(true, false, false, Key::Space),
            Self::Quit => combo(true, false, false, Key::Q),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct KeyCombo {
    key: Key,
    ctrl: bool,
    shift: bool,
    alt: bool,
}

impl KeyCombo {
    fn modifiers(self) -> Modifiers {
        Modifiers {
            ctrl: self.ctrl,
            shift: self.shift,
            alt: self.alt,
            mac_cmd: false,
            command: false,
        }
    }

    fn from_event(key: Key, modifiers: Modifiers) -> Self {
        Self {
            key,
            ctrl: modifiers.ctrl || modifiers.command,
            shift: modifiers.shift,
            alt: modifiers.alt,
        }
    }

    fn label(self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        parts.push(
            match self.key {
                Key::Comma => ",",
                Key::Period => ".",
                Key::Slash => "/",
                Key::Backslash => "\\",
                Key::Backtick => "`",
                Key::Minus => "-",
                Key::Equals => "=",
                Key::Plus => "Plus",
                Key::Semicolon => ";",
                Key::Colon => ":",
                other => other.name(),
            }
            .to_string(),
        );
        parts.join("+")
    }

    fn parse(text: &str) -> Option<Self> {
        let parts: Vec<&str> = text.split('+').filter(|part| !part.is_empty()).collect();
        let (key_name, modifier_parts) = parts.split_last()?;
        let key = Key::from_name(key_name)?;
        let mut combo = Self {
            key,
            ctrl: false,
            shift: false,
            alt: false,
        };
        for modifier in modifier_parts {
            match modifier.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => combo.ctrl = true,
                "shift" => combo.shift = true,
                "alt" | "option" => combo.alt = true,
                _ => return None,
            }
        }
        Some(combo)
    }

    /// A plain letter/digit would make normal typing impossible.
    fn is_safe(self) -> bool {
        self.ctrl
            || self.alt
            || matches!(
                self.key,
                Key::F1
                    | Key::F2
                    | Key::F3
                    | Key::F4
                    | Key::F5
                    | Key::F6
                    | Key::F7
                    | Key::F8
                    | Key::F9
                    | Key::F10
                    | Key::F11
                    | Key::F12
                    | Key::Escape
            )
    }
}

#[derive(Clone, Debug)]
struct KeyBindings {
    map: HashMap<Action, KeyCombo>,
}

impl Default for KeyBindings {
    fn default() -> Self {
        Self {
            map: ACTIONS
                .iter()
                .map(|action| (*action, action.default_combo()))
                .collect(),
        }
    }
}

impl KeyBindings {
    fn from_settings(saved: &HashMap<String, String>) -> Self {
        let mut bindings = Self::default();
        for action in ACTIONS {
            if let Some(text) = saved.get(action.id()) {
                if let Some(combo) = KeyCombo::parse(text) {
                    bindings.map.insert(action, combo);
                }
            }
        }
        bindings
    }

    fn to_settings(&self) -> HashMap<String, String> {
        ACTIONS
            .iter()
            .map(|action| (action.id().to_string(), self.get(*action).label()))
            .collect()
    }

    fn get(&self, action: Action) -> KeyCombo {
        self.map
            .get(&action)
            .copied()
            .unwrap_or_else(|| action.default_combo())
    }

    fn set(&mut self, action: Action, combo: KeyCombo) {
        self.map.insert(action, combo);
    }

    fn reset(&mut self, action: Action) {
        self.map.insert(action, action.default_combo());
    }

    fn owner(&self, combo: KeyCombo, except: Action) -> Option<Action> {
        ACTIONS
            .iter()
            .copied()
            .find(|action| *action != except && self.get(*action) == combo)
    }

    fn consume(&self, ui: &mut egui::Ui, action: Action) -> bool {
        let combo = self.get(action);
        ui.input_mut(|i| i.consume_key(combo.modifiers(), combo.key))
    }
}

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
    /// Extra roots to scan for projects (Ctrl+O). Empty = sensible defaults
    /// derived from your recent workspaces plus ~/dev, ~/projects, etc.
    #[serde(default)]
    project_roots: Vec<String>,
    /// Optional external checker overrides, keyed by extension. Each is a
    /// program plus arguments; `{file}` is replaced with the current path.
    #[serde(default)]
    check_commands: HashMap<String, Vec<String>>,
    /// Optional terminal shell override (program plus arguments).
    #[serde(default)]
    terminal_shell: Option<Vec<String>>,
    /// Terminal drawer height in pixels, persisted across launches.
    #[serde(default = "default_terminal_height")]
    terminal_height: f32,
    /// None = wrap prose automatically; Some = user's global choice.
    #[serde(default)]
    word_wrap: Option<bool>,
    /// Close HTML/XML/JSX tags automatically.
    #[serde(default = "default_true")]
    auto_close_tags: bool,
    /// Automatically pair brackets and quotes.
    #[serde(default = "default_true")]
    auto_pairs: bool,
    /// User overrides for the small set of configurable shortcuts.
    #[serde(default)]
    keybindings: HashMap<String, String>,
}

fn default_true() -> bool {
    true
}

fn default_terminal_height() -> f32 {
    320.0
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "everforest".into(),
            font_size: DEFAULT_FONT_SIZE,
            file_pilot: None,
            project_roots: Vec::new(),
            check_commands: HashMap::new(),
            terminal_shell: None,
            terminal_height: default_terminal_height(),
            word_wrap: None,
            auto_close_tags: true,
            auto_pairs: true,
            keybindings: HashMap::new(),
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
enum FinderMode {
    /// Ctrl+P: files in the current workspace only.
    #[default]
    Files,
    /// Ctrl+O: files and folders anywhere on the local drives.
    Global,
    /// Ctrl+R: recent workspaces.
    Recent,
}

#[derive(Default)]
struct FinderState {
    mode: FinderMode,
    open: bool,
    query: String,
    selected: usize,
    focus: bool,
    scroll_to_selected: bool,
}

/// On-demand problems for the current file. Never shown while typing.
#[derive(Default)]
struct ProblemsState {
    open: bool,
    checking: bool,
    diagnostics: Vec<Diagnostic>,
    selected: usize,
    tool: Option<String>,
    note: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LspMode {
    #[default]
    Hover,
    Definition,
    References,
    Completion,
}

#[derive(Clone)]
struct LspListItem {
    label: String,
    detail: Option<String>,
    location: Option<LspLocation>,
    insert: Option<String>,
    edit_range: Option<(LspPosition, LspPosition)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiskStamp {
    modified: Option<SystemTime>,
    len: u64,
}

struct ExternalConflict {
    path: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SettingsSection {
    #[default]
    Editor,
    Appearance,
    Keys,
}

#[derive(Default)]
struct SettingsUiState {
    open: bool,
    section: SettingsSection,
    selected: usize,
    capturing: Option<Action>,
    notice: Option<String>,
    scroll_to_selected: bool,
}

#[derive(Default)]
struct LspUiState {
    open: bool,
    mode: LspMode,
    loading: bool,
    note: Option<String>,
    hover: Option<String>,
    items: Vec<LspListItem>,
    selected: usize,
    query: String,
    request_id: Option<i64>,
    context: Option<RequestContext>,
    started: Option<Instant>,
    focus: bool,
    scroll_to_selected: bool,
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

/// One result of the finder. Which variants appear depends on the mode:
/// Ctrl+P shows files, Ctrl+O shows workspaces.
#[derive(Clone, Debug)]
enum FinderRow {
    File {
        display: String,
        path: PathBuf,
        score: i64,
    },
    /// A workspace you used before, or a project found by the scan.
    Workspace {
        display: String,
        path: PathBuf,
        score: i64,
    },
    /// A validated absolute path typed into the field.
    GoTo { path: PathBuf, is_dir: bool },
    /// Ctrl+P found nothing locally; one Enter retries the query globally.
    SearchEverywhere { query: String },
}

impl FinderRow {
    fn display(&self) -> String {
        match self {
            FinderRow::File { display, .. } => display.clone(),
            FinderRow::Workspace { display, .. } => {
                format!("{}/", display.trim_end_matches('/'))
            }
            FinderRow::GoTo { path, is_dir } => {
                let shown = clean_path_display(path).replace('\\', "/");
                if *is_dir {
                    format!("{shown}/")
                } else {
                    shown
                }
            }
            FinderRow::SearchEverywhere { query } => {
                format!("Search all folders for “{query}”")
            }
        }
    }

    fn path(&self) -> &Path {
        match self {
            FinderRow::File { path, .. }
            | FinderRow::Workspace { path, .. }
            | FinderRow::GoTo { path, .. } => path,
            FinderRow::SearchEverywhere { .. } => Path::new(""),
        }
    }

    fn score(&self) -> i64 {
        match self {
            FinderRow::File { score, .. } | FinderRow::Workspace { score, .. } => *score,
            FinderRow::GoTo { .. } => i64::MAX,
            FinderRow::SearchEverywhere { .. } => i64::MIN,
        }
    }
}

/// Path-input overlay for "Save as…" (relocating a draft or a saved file).
#[derive(Default)]
struct SaveAsState {
    open: bool,
    path: String,
    focus: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum FileOpKind {
    #[default]
    NewFile,
    NewFolder,
    Rename,
    Delete,
}

impl FileOpKind {
    fn title(self) -> &'static str {
        match self {
            FileOpKind::NewFile => "New file",
            FileOpKind::NewFolder => "New folder",
            FileOpKind::Rename => "Rename file",
            FileOpKind::Delete => "Move to Recycle Bin",
        }
    }

    fn action(self) -> &'static str {
        match self {
            FileOpKind::NewFile => "create",
            FileOpKind::NewFolder => "create",
            FileOpKind::Rename => "rename",
            FileOpKind::Delete => "delete",
        }
    }
}

/// One small keyboard-only file operation at a time.
#[derive(Default)]
struct FileOpState {
    open: bool,
    kind: FileOpKind,
    /// Just the name, or a relative path. Never a pre-filled timestamp/untitled.
    name: String,
    /// The folder shown under the field; the name resolves against it.
    directory: PathBuf,
    focus: bool,
    error: Option<String>,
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
                label: "Settings",
                shortcut: "Ctrl+Shift+,",
                run: |glyph, _ctx| glyph.open_settings(),
            },
            CommandDef {
                label: "Reveal settings file",
                shortcut: "",
                run: |glyph, _ctx| glyph.reveal_settings_file(),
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
                    glyph.finder.open = false;
                    glyph.open_find();
                },
            },
            CommandDef {
                label: "Toggle problems",
                shortcut: "Ctrl+Shift+E",
                run: |glyph, _ctx| glyph.check_current_file(),
            },
            CommandDef {
                label: "Go to definition",
                shortcut: "F12",
                run: |glyph, _ctx| glyph.start_lsp_request(RequestKind::Definition),
            },
            CommandDef {
                label: "Find references",
                shortcut: "Shift+F12",
                run: |glyph, _ctx| glyph.start_lsp_request(RequestKind::References),
            },
            CommandDef {
                label: "Hover information",
                shortcut: "Ctrl+K",
                run: |glyph, _ctx| glyph.start_lsp_request(RequestKind::Hover),
            },
            CommandDef {
                label: "Complete at caret",
                shortcut: "Ctrl+Space",
                run: |glyph, _ctx| glyph.start_lsp_request(RequestKind::Completion),
            },
            CommandDef {
                label: "Toggle word wrap",
                shortcut: "Alt+Z",
                run: |glyph, _ctx| glyph.toggle_word_wrap(),
            },
            CommandDef {
                label: "Toggle terminal",
                shortcut: "Ctrl+T",
                run: |glyph, ctx| glyph.toggle_terminal(ctx),
            },
            CommandDef {
                label: "Restart terminal",
                shortcut: "",
                run: |glyph, ctx| glyph.restart_terminal(ctx),
            },
            CommandDef {
                label: "Open terminal here",
                shortcut: "",
                run: |glyph, ctx| glyph.open_terminal_here(ctx),
            },
            CommandDef {
                label: "Replace",
                shortcut: "Ctrl+H",
                run: |glyph, _ctx| {
                    glyph.finder.open = false;
                    glyph.open_replace();
                },
            },
            CommandDef {
                label: "Go to line",
                shortcut: "Ctrl+G",
                run: |glyph, _ctx| {
                    glyph.finder.open = false;
                    glyph.search.open_goto();
                },
            },
            CommandDef {
                label: "Search workspace",
                shortcut: "Ctrl+Shift+F",
                run: |glyph, _ctx| {
                    glyph.finder.open = false;
                    glyph.search.open_ws();
                },
            },
            CommandDef {
                label: "Search project files",
                shortcut: "Ctrl+P",
                run: |glyph, _ctx| glyph.open_finder(FinderMode::Files),
            },
            CommandDef {
                label: "Save now",
                shortcut: "Ctrl+S",
                run: |glyph, _ctx| glyph.flush_save(),
            },
            CommandDef {
                label: "Save as…",
                shortcut: "Ctrl+Shift+S",
                run: |glyph, _ctx| glyph.open_save_as(),
            },
            CommandDef {
                label: "New file",
                shortcut: "Ctrl+N",
                run: |glyph, _ctx| glyph.open_file_op(FileOpKind::NewFile),
            },
            CommandDef {
                label: "New folder",
                shortcut: "Ctrl+Shift+N",
                run: |glyph, _ctx| glyph.open_file_op(FileOpKind::NewFolder),
            },
            CommandDef {
                label: "Rename current file",
                shortcut: "F2",
                run: |glyph, _ctx| glyph.open_file_op(FileOpKind::Rename),
            },
            CommandDef {
                label: "Duplicate current file",
                shortcut: "",
                run: |glyph, _ctx| glyph.duplicate_current_file(),
            },
            CommandDef {
                label: "Move current file to Recycle Bin",
                shortcut: "",
                run: |glyph, _ctx| glyph.open_file_op(FileOpKind::Delete),
            },
            CommandDef {
                label: "Copy file path",
                shortcut: "",
                run: |glyph, ctx| glyph.copy_current_path(ctx, false),
            },
            CommandDef {
                label: "Copy relative file path",
                shortcut: "",
                run: |glyph, ctx| glyph.copy_current_path(ctx, true),
            },
            CommandDef {
                label: "Reveal in Explorer",
                shortcut: "",
                run: |glyph, _ctx| glyph.reveal_in_explorer(),
            },
            CommandDef {
                label: "Find file or folder anywhere",
                shortcut: "Ctrl+O",
                run: |glyph, _ctx| glyph.open_finder(FinderMode::Global),
            },
            CommandDef {
                label: "Recent projects",
                shortcut: "Ctrl+R",
                run: |glyph, _ctx| glyph.open_finder(FinderMode::Recent),
            },
            CommandDef {
                label: "Rebuild file index",
                shortcut: "",
                run: |glyph, _ctx| glyph.rebuild_global_index(),
            },
            CommandDef {
                label: "Reload workspace index",
                shortcut: "",
                run: |glyph, _ctx| glyph.rescan_workspace(),
            },
            CommandDef {
                label: "Use this folder as workspace",
                shortcut: "",
                run: |glyph, _ctx| {
                    let dir = glyph.browse_root();
                    glyph.set_workspace(dir);
                    glyph.open_finder(FinderMode::Files);
                },
            },
            CommandDef {
                label: "Quit glyph",
                shortcut: "Ctrl+Q",
                run: |glyph, ctx| glyph.quit(ctx),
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

/// The selection pill color used by list rows (soft accent).
fn row_accent(theme: &Theme) -> Color32 {
    Color32::from_rgba_unmultiplied(theme.accent.r(), theme.accent.g(), theme.accent.b(), 48)
}

/// A palette row: full-width clickable row, accent pill when selected,
/// truncated label on the left, shortcut hint right-aligned. Composed
/// manually so the pill is always perfectly centred on its text, and the
/// label gets an exact character budget from the remaining width.
fn palette_row(
    ui: &mut egui::Ui,
    make_job: impl FnOnce(usize) -> egui::text::LayoutJob,
    selected: bool,
    accent_soft: Color32,
    hint: &str,
    theme: &Theme,
) -> egui::Response {
    let row_h = 26.0;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, row_h), egui::Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect.shrink2(egui::vec2(0.0, 2.0)), 6.0, accent_soft);
    }

    let small_font = egui::FontId::monospace(12.0);
    let hint_galley = painter.layout_no_wrap(hint.to_string(), small_font, theme.muted);
    let hint_w = hint_galley.size().x;
    painter.galley(
        egui::Pos2::new(
            rect.max.x - 8.0 - hint_w,
            rect.center().y - hint_galley.size().y / 2.0,
        ),
        hint_galley,
        theme.muted,
    );

    let label_right = rect.max.x - hint_w - 20.0;
    let char_w = ui.fonts_mut(|f| f.glyph_width(&theme.font_id(), 'M'));
    let budget = (((label_right - rect.min.x - 8.0) / char_w).floor() as usize).max(12);
    let job = make_job(budget);

    let label_rect = egui::Rect::from_min_max(
        rect.min + egui::vec2(8.0, 0.0),
        egui::Pos2::new(label_right, rect.max.y),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(label_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.add(egui::Label::new(job).truncate());
        },
    );
    response
}

/// Parent dimmed, filename bright, matched characters tinted — one line.
fn file_result_job(
    display: &str,
    query: &str,
    theme: &Theme,
    max_chars: usize,
) -> egui::text::LayoutJob {
    let (parent, name) = match display.rsplit_once('/') {
        Some((parent, name)) => (format!("{parent}/"), name.to_string()),
        None => (String::new(), display.to_string()),
    };
    let budget = max_chars.saturating_sub(name.chars().count());
    let mut job = egui::text::LayoutJob::default();
    if !parent.is_empty() {
        append_highlighted(
            &mut job,
            &fit_head(&parent, budget),
            query,
            theme,
            theme.muted,
        );
    }
    append_highlighted(&mut job, &name, query, theme, theme.fg);
    job
}

/// Workspace row: folder glyph, dim parent path, bright project name.
fn workspace_result_job(
    display: &str,
    query: &str,
    theme: &Theme,
    max_chars: usize,
) -> egui::text::LayoutJob {
    let (parent, name) = match display.rsplit_once('/') {
        Some((parent, name)) => (format!("{parent}/"), name.to_string()),
        None => (String::new(), display.to_string()),
    };
    let budget = max_chars.saturating_sub(name.chars().count() + 3);
    let mut job = egui::text::LayoutJob::default();
    job.append(
        "›  ",
        0.0,
        egui::text::TextFormat::simple(theme.font_id(), theme.accent),
    );
    if !parent.is_empty() {
        append_highlighted(
            &mut job,
            &fit_head(&parent, budget),
            query,
            theme,
            theme.muted,
        );
    }
    append_highlighted(&mut job, &name, query, theme, theme.fg);
    job
}

/// A file to open when a workspace is chosen: code first, docs last, and
/// shallow files before deep ones.
fn first_workspace_file(index: &WorkspaceIndex) -> Option<PathBuf> {
    index
        .files()
        .iter()
        .min_by_key(|file| {
            (
                auto_open_priority(&file.path),
                file.display.matches('/').count(),
                file.display.as_str(),
            )
        })
        .map(|file| file.path.clone())
}

fn auto_open_priority(path: &Path) -> u8 {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("py") | Some("java") => 0,
        Some("md") | Some("txt") => 2,
        _ => 1,
    }
}

/// Soft accent wash used by rows and chips.
fn accent_wash(theme: &Theme, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(theme.accent.r(), theme.accent.g(), theme.accent.b(), alpha)
}

/// A file-type tag such as `RS` or `MD`, drawn at the right of a row.
fn ext_tag(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_uppercase();
    (1..=4).contains(&ext.len()).then_some(ext)
}

/// Append `text` to a job, tinting the characters that matched `query` and
/// leaving the rest in `base`. Filtering then explains itself.
fn append_highlighted(
    job: &mut egui::text::LayoutJob,
    text: &str,
    query: &str,
    theme: &Theme,
    base: Color32,
) {
    let q: Vec<char> = query.trim().to_lowercase().chars().collect();
    if q.is_empty() {
        job.append(
            text,
            0.0,
            egui::text::TextFormat::simple(theme.font_id(), base),
        );
        return;
    }
    let mut qi = 0usize;
    let mut run = String::new();
    let mut run_color = base;
    for ch in text.chars() {
        let matched = qi < q.len() && ch.to_lowercase().eq(std::iter::once(q[qi]));
        if matched {
            qi += 1;
        }
        let color = if matched { theme.accent } else { base };
        if color != run_color && !run.is_empty() {
            job.append(
                &run,
                0.0,
                egui::text::TextFormat::simple(theme.font_id(), run_color),
            );
            run.clear();
        }
        run_color = color;
        run.push(ch);
    }
    if !run.is_empty() {
        job.append(
            &run,
            0.0,
            egui::text::TextFormat::simple(theme.font_id(), run_color),
        );
    }
}

/// One fixed-height result row: accent bar and soft pill when selected,
/// truncated label on the left, a small tag on the right.
fn finder_result_row(
    ui: &mut egui::Ui,
    job: egui::text::LayoutJob,
    tag: Option<&str>,
    selected: bool,
    row_h: f32,
    theme: &Theme,
    accent_soft: Color32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::click(),
    );
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect.shrink2(egui::vec2(0.0, 2.0)), 7.0, accent_soft);
        painter.rect_filled(
            egui::Rect::from_min_size(
                rect.min + egui::vec2(0.0, 5.0),
                egui::vec2(2.0, row_h - 10.0),
            ),
            1.0,
            theme.accent,
        );
    } else if response.hovered() {
        painter.rect_filled(
            rect.shrink2(egui::vec2(0.0, 2.0)),
            7.0,
            accent_wash(theme, 16),
        );
    }

    let tag_w = if let Some(tag) = tag {
        let galley =
            painter.layout_no_wrap(tag.to_string(), egui::FontId::monospace(10.0), theme.muted);
        let width = galley.size().x + 12.0;
        painter.galley(
            egui::Pos2::new(
                rect.max.x - 12.0 - galley.size().x,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            theme.muted,
        );
        width
    } else {
        0.0
    };

    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                rect.min + egui::vec2(12.0, 0.0),
                egui::Pos2::new(rect.max.x - tag_w, rect.max.y),
            ))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            ui.add(egui::Label::new(job).truncate());
        },
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

/// A keycap + label for the footer, e.g. `[↵] open`.
fn key_hint(ui: &mut egui::Ui, theme: &Theme, key: &str, label: &str) {
    egui::Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(
            theme.hairline.r(),
            theme.hairline.g(),
            theme.hairline.b(),
            150,
        ))
        .stroke(egui::Stroke::new(1.0, theme.hairline))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(key)
                    .font(egui::FontId::monospace(10.0))
                    .color(theme.fg),
            );
        });
    ui.label(
        egui::RichText::new(label)
            .font(egui::FontId::monospace(11.0))
            .color(theme.muted),
    );
    ui.add_space(10.0);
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

/// Whether `file` lives inside `project`, ignoring the differences in form
/// that the same directory can pick up on the way through the app: Windows'
/// canonical `\\?\` prefix, separator direction and letter case. The global
/// index normalises paths on insert while the project list holds whatever
/// `canonicalize` returned (and falls back to the raw path if it ever fails),
/// so a plain `starts_with` silently misses and adoption falls back to the
/// file's own folder.
fn same_tree(project: &Path, file: &Path) -> bool {
    #[cfg(windows)]
    fn canonical_form(path: &Path) -> PathBuf {
        // Verbatim paths reject `/`, so normalise separators before stripping
        // the prefix. Windows paths are case-insensitive.
        let text = path.to_string_lossy().replace('/', "\\");
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
        PathBuf::from(text.to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    fn canonical_form(path: &Path) -> PathBuf {
        path.to_path_buf()
    }
    canonical_form(file).starts_with(canonical_form(project))
}

fn default_word_wrap(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "md" | "markdown" | "txt" | "rst"
    )
}

pub struct Glyph {
    theme: Theme,
    buffer: Buffer,
    editor: EditorState,
    highlight: HighlightHandle,
    save_worker: SaveHandle,
    /// Bumped on every save request; a background save only marks the
    /// buffer clean if its revision still matches.
    save_seq: u64,
    /// Text revision the last queued save was taken from.
    save_rev: u64,
    dirty_at: Option<Instant>,
    was_focused: bool,
    last_edit: Option<Instant>,
    workspace_worker: WorkspaceWorker,
    workspace_watcher: WorkspaceWatcher,
    workspace: Option<WorkspaceIndex>,
    workspace_root: Option<PathBuf>,
    workspace_refreshed_at: Option<Instant>,
    /// Background project/index warmup starts after the first frames, so the
    /// window appears immediately and typing never competes with a cold disk.
    warmup_at: Instant,
    warmed_up: bool,
    index_started: bool,
    project_worker: ProjectWorker,
    /// Project roots discovered by the background scan, cached on disk.
    projects: Vec<PathBuf>,
    projects_scanned_at: Option<Instant>,
    project_roots_setting: Vec<String>,
    /// Every indexed code/text file and folder on the local drives, for Ctrl+O.
    global_index: GlobalIndex,
    index_worker: IndexWorker,
    index_checked_at: Option<Instant>,
    workspace_error: Option<String>,
    recent: Vec<RecentEntry>,
    finder: FinderState,
    search: SearchState,
    palette: PaletteState,
    recent_workspaces: Vec<PathBuf>,
    save_as: SaveAsState,
    file_op: FileOpState,
    file_pilot: Option<String>,
    /// Search results cached per query — recomputing the fuzzy rank over the
    /// whole file index every frame was making overlays jank on big projects.
    finder_cache: Option<(String, Arc<Vec<FinderRow>>)>,
    palette_cache: Option<(String, Vec<PaletteEntry>)>,
    find_cache: Option<(String, Vec<Match>)>,
    /// A workspace was chosen and we still owe the user a file from it.
    pending_auto_open: bool,
    check_worker: CheckWorker,
    check_seq: u64,
    check_commands: HashMap<String, Vec<String>>,
    problems: ProblemsState,
    lsp: LspManager,
    lsp_ui: LspUiState,
    terminal: Option<TerminalState>,
    terminal_open: bool,
    terminal_focus: bool,
    terminal_height: f32,
    terminal_shell: Option<Vec<String>>,
    word_wrap_setting: Option<bool>,
    auto_close_tags: bool,
    auto_pairs: bool,
    keybindings: KeyBindings,
    settings_ui: SettingsUiState,
    disk_stamp: Option<DiskStamp>,
    save_pending: bool,
    external_conflict: Option<ExternalConflict>,
    last_disk_check: Instant,
    ipc: Option<std::sync::mpsc::Receiver<IpcMessage>>,
    /// The item currently hovering over the window during a native drag.
    drop_hover: Option<PathBuf>,
    /// Pins the hover pill in UI tests (native drag events are not synthetic).
    #[cfg(test)]
    drop_hover_for_test: Option<PathBuf>,
    /// Test override for where settings/recent live (None → user config dir).
    settings_dir: Option<PathBuf>,
    error: Option<String>,
}

impl Glyph {
    pub fn new(cc: &eframe::CreationContext<'_>, path: Option<PathBuf>) -> Self {
        Self::new_with_config(cc, path, None)
    }

    pub fn set_ipc(&mut self, receiver: Option<std::sync::mpsc::Receiver<IpcMessage>>) {
        self.ipc = receiver;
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
        let disk_stamp = buffer.path().and_then(disk_stamp_of);

        let mut app = Self {
            theme,
            buffer,
            editor: EditorState::default(),
            highlight: HighlightHandle::new(),
            save_worker: SaveHandle::new(),
            save_seq: 0,
            save_rev: 0,
            dirty_at: None,
            was_focused: true,
            last_edit: None,
            workspace_worker: WorkspaceWorker::new(),
            workspace_watcher: WorkspaceWatcher::new(cc.egui_ctx.clone()),
            workspace: None,
            workspace_root: None,
            workspace_refreshed_at: None,
            warmup_at: Instant::now(),
            warmed_up: false,
            index_started: false,
            project_worker: ProjectWorker::new(),
            projects: load_projects_in(settings_dir.as_deref()),
            projects_scanned_at: None,
            project_roots_setting: settings.project_roots.clone(),
            global_index: GlobalIndex::default(),
            index_worker: IndexWorker::new(),
            index_checked_at: None,
            workspace_error: None,
            recent: load_recent_in(settings_dir.as_deref()),
            finder: FinderState::default(),
            search: SearchState::default(),
            palette: PaletteState::default(),
            save_as: SaveAsState::default(),
            file_op: FileOpState::default(),
            file_pilot: settings.file_pilot.clone(),
            recent_workspaces: load_workspaces_in(settings_dir.as_deref()),
            finder_cache: None,
            palette_cache: None,
            find_cache: None,
            pending_auto_open: false,
            check_worker: CheckWorker::new(),
            check_seq: 0,
            check_commands: settings.check_commands.clone(),
            problems: ProblemsState::default(),
            lsp: LspManager::new(),
            lsp_ui: LspUiState::default(),
            terminal: None,
            terminal_open: false,
            terminal_focus: false,
            terminal_height: settings.terminal_height.clamp(120.0, 900.0),
            terminal_shell: settings.terminal_shell.clone(),
            word_wrap_setting: settings.word_wrap,
            auto_close_tags: settings.auto_close_tags,
            auto_pairs: settings.auto_pairs,
            keybindings: KeyBindings::from_settings(&settings.keybindings),
            settings_ui: SettingsUiState::default(),
            disk_stamp,
            save_pending: false,
            external_conflict: None,
            last_disk_check: Instant::now(),
            ipc: None,
            drop_hover: None,
            #[cfg(test)]
            drop_hover_for_test: None,
            settings_dir: settings_dir.clone(),
            error,
        };
        app.editor.set_auto_close_tags(app.auto_close_tags);
        app.editor.set_auto_pairs(app.auto_pairs);
        app.request_highlight(true);
        if let Some(path) = &initial_path {
            let wrap = app
                .word_wrap_setting
                .unwrap_or_else(|| default_word_wrap(path));
            app.editor.set_word_wrap(wrap);
        }
        if let Some(path) = initial_path {
            app.record_open(&path);
        } else {
            // No CLI argument: restore the last session — workspace, file
            // and caret. Silent: no dialogs, no switcher popping up.
            let session = load_session(settings_dir.as_deref());
            if let Some(workspace) = session.workspace.clone() {
                let root = PathBuf::from(&workspace);
                if root.is_dir() {
                    app.set_workspace_no_open(root);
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

    fn toggle_word_wrap(&mut self) {
        let on = !self.editor.word_wrap_enabled();
        self.editor.set_word_wrap(on);
        self.word_wrap_setting = Some(on);
        save_settings(self);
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
        let path = path.canonicalize().unwrap_or(path);
        if self.buffer.path() == Some(path.as_path()) {
            return;
        }
        self.close_problems();
        self.close_lsp();
        self.external_conflict = None;
        // Opening something inside the chosen workspace satisfies the
        // "find me a file there" promise; do not replace it later.
        if self
            .workspace_root
            .as_ref()
            .is_some_and(|root| path.starts_with(root))
        {
            self.pending_auto_open = false;
        }
        // Autosave means never blocking a switch on "unsaved changes": flush
        // the outgoing buffer, then swap. Nothing typed is ever discarded.
        if self.buffer.dirty() {
            self.flush_save();
            if self.buffer.dirty() {
                // External conflict or a failed write: keep the current buffer
                // rather than silently discarding unsaved work.
                return;
            }
        }
        match Buffer::open(&path) {
            Ok(buffer) => {
                self.buffer = buffer;
                // New/opened files become searchable immediately.
                self.global_index.ensure_file(&path);
                self.note_workspace_file(&path);
                self.finder_cache = None;
                self.save_seq += 1; // any in-flight save is now stale
                self.dirty_at = None;
                self.editor = EditorState::default();
                let wrap = self
                    .word_wrap_setting
                    .unwrap_or_else(|| default_word_wrap(&path));
                self.editor.set_word_wrap(wrap);
                self.editor.set_auto_close_tags(self.auto_close_tags);
                self.editor.set_auto_pairs(self.auto_pairs);
                self.disk_stamp = disk_stamp_of(&path);
                self.save_pending = false;
                self.last_disk_check = Instant::now();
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

    fn any_overlay_open(&self) -> bool {
        self.finder.open
            || self.palette.open
            || self.save_as.open
            || self.file_op.open
            || self.problems.open
            || self.lsp_ui.open
            || self.external_conflict.is_some()
            || self.settings_ui.open
            || self.search.any_open()
    }

    /// Where "Save as…" and reveal start: the workspace, the current file's
    /// folder, then home.
    fn browse_root(&self) -> PathBuf {
        self.workspace_root
            .as_ref()
            .filter(|dir| dir.is_dir())
            .cloned()
            .or_else(|| {
                self.buffer
                    .path()
                    .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                    .filter(|d| d.is_dir())
            })
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn open_settings(&mut self) {
        self.close_problems();
        self.finder.open = false;
        self.palette.open = false;
        self.save_as.open = false;
        self.file_op.open = false;
        self.search.close_all();
        self.close_lsp();
        self.settings_ui = SettingsUiState {
            open: true,
            ..Default::default()
        };
    }

    fn reveal_settings_file(&mut self) {
        let Some(root) = config_root(self.settings_dir.as_deref()) else {
            return;
        };
        let path = root.join("settings.json");
        if !path.exists() {
            save_settings(self);
        }
        #[cfg(not(test))]
        {
            let argument = format!("/select,{}", path.display());
            match std::process::Command::new("explorer.exe")
                .arg(argument)
                .spawn()
            {
                Ok(_) => self.error = None,
                Err(error) => self.error = Some(format!("couldn't open Explorer: {error}")),
            }
        }
        #[cfg(test)]
        {
            let _ = path;
        }
    }

    fn settings_row_count(&self) -> usize {
        match self.settings_ui.section {
            SettingsSection::Editor => 3,
            SettingsSection::Appearance => 3,
            SettingsSection::Keys => ACTIONS.len(),
        }
    }

    fn toggle_auto_close_tags(&mut self) {
        self.auto_close_tags = !self.auto_close_tags;
        self.editor.set_auto_close_tags(self.auto_close_tags);
        save_settings(self);
    }

    fn toggle_auto_pairs(&mut self) {
        self.auto_pairs = !self.auto_pairs;
        self.editor.set_auto_pairs(self.auto_pairs);
        save_settings(self);
    }

    fn cycle_font_size(&mut self, ctx: &egui::Context) {
        let next = (preset_index(self.theme.font_size) + 1) % FONT_PRESETS.len();
        self.set_font_size(ctx, FONT_PRESETS[next].0);
    }

    fn activate_settings_row(&mut self, ctx: &egui::Context) {
        let index = self.settings_ui.selected;
        match self.settings_ui.section {
            SettingsSection::Editor => match index {
                0 => self.toggle_auto_close_tags(),
                1 => self.toggle_auto_pairs(),
                2 => self.toggle_word_wrap(),
                _ => {}
            },
            SettingsSection::Appearance => match index {
                0 => self.toggle_theme(ctx),
                1 => self.cycle_font_size(ctx),
                2 => self.reveal_settings_file(),
                _ => {}
            },
            SettingsSection::Keys => {
                if let Some(action) = ACTIONS.get(index).copied() {
                    self.settings_ui.capturing = Some(action);
                    self.settings_ui.notice = None;
                }
            }
        }
    }

    fn capture_settings_key(&mut self, ui: &mut egui::Ui) {
        let Some(action) = self.settings_ui.capturing else {
            return;
        };
        let mut captured = None;
        let mut cancel = false;
        let mut reset = false;
        ui.input_mut(|input| {
            input.events.retain(|event| match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if *key == Key::Escape {
                        cancel = true;
                    } else if matches!(*key, Key::Backspace | Key::Delete) {
                        reset = true;
                    } else {
                        captured = Some((*key, *modifiers));
                    }
                    false
                }
                egui::Event::Key { .. } => false,
                _ => true,
            });
        });
        if cancel {
            self.settings_ui.capturing = None;
            self.settings_ui.notice = None;
            return;
        }
        if reset {
            self.keybindings.reset(action);
            save_settings(self);
            self.settings_ui.capturing = None;
            self.settings_ui.notice = Some("Reset to default".into());
            return;
        }
        let Some((key, modifiers)) = captured else {
            return;
        };
        let combo = KeyCombo::from_event(key, modifiers);
        if !combo.is_safe() {
            self.settings_ui.notice = Some("Use Ctrl/Alt or a function key".into());
            return;
        }
        if let Some(owner) = self.keybindings.owner(combo, action) {
            self.settings_ui.notice = Some(format!("Already used by {}", owner.label()));
            return;
        }
        self.keybindings.set(action, combo);
        save_settings(self);
        self.settings_ui.capturing = None;
        self.settings_ui.notice = Some("Shortcut saved".into());
    }

    fn update_settings(&mut self, ui: &mut egui::Ui) {
        if !self.settings_ui.open || self.settings_ui.capturing.is_some() {
            return;
        }
        if self.finder.open
            || self.palette.open
            || self.save_as.open
            || self.file_op.open
            || self.problems.open
            || self.lsp_ui.open
            || self.external_conflict.is_some()
            || self.search.any_open()
        {
            self.settings_ui.open = false;
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.settings_ui.open = false;
            return;
        }
        let shift = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
            self.settings_ui.section = match self.settings_ui.section {
                SettingsSection::Editor => SettingsSection::Appearance,
                SettingsSection::Appearance => SettingsSection::Keys,
                SettingsSection::Keys => SettingsSection::Editor,
            };
            self.settings_ui.selected = 0;
            self.settings_ui.scroll_to_selected = true;
        }
        if ui.input_mut(|i| i.consume_key(shift, Key::Tab)) {
            self.settings_ui.section = match self.settings_ui.section {
                SettingsSection::Editor => SettingsSection::Keys,
                SettingsSection::Appearance => SettingsSection::Editor,
                SettingsSection::Keys => SettingsSection::Appearance,
            };
            self.settings_ui.selected = 0;
            self.settings_ui.scroll_to_selected = true;
        }
        let count = self.settings_row_count();
        if count == 0 {
            return;
        }
        self.settings_ui.selected = self.settings_ui.selected.min(count - 1);
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            self.settings_ui.selected = (self.settings_ui.selected + 1) % count;
            self.settings_ui.scroll_to_selected = true;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            self.settings_ui.selected = (self.settings_ui.selected + count - 1) % count;
            self.settings_ui.scroll_to_selected = true;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            self.activate_settings_row(ui.ctx());
        }
    }

    #[allow(deprecated)]
    fn show_settings(&mut self, ctx: &egui::Context) {
        if !self.settings_ui.open {
            return;
        }
        let theme = self.theme.clone();
        let row_h = (theme.font_size * 1.55).max(30.0);
        let accent_soft = row_accent(&theme);
        let section = self.settings_ui.section;
        let selected = self.settings_ui.selected;
        let scroll_to_selected = self.settings_ui.scroll_to_selected;
        let capturing = self.settings_ui.capturing;
        let notice = self.settings_ui.notice.clone();
        let auto_close = self.auto_close_tags;
        let auto_pairs = self.auto_pairs;
        let word_wrap = match self.word_wrap_setting {
            None => "Auto (prose)",
            Some(true) => "On",
            Some(false) => "Off",
        };
        let font_label = FONT_PRESETS[preset_index(self.theme.font_size)].1;
        let settings_path = config_root(self.settings_dir.as_deref())
            .map(|root| root.join("settings.json"))
            .map(|path| clean_path_display(&path))
            .unwrap_or_else(|| "settings.json".into());
        let body_height = (ctx.content_rect().height() - 280.0).clamp(90.0, 430.0);
        let mut clicked_section = None;
        let mut clicked_row = None;
        let modal = centered_modal("glyph-settings", 1.0);
        modal
            .backdrop_color(faded_backdrop(&theme, 170.0, 1.0))
            .frame(theme.modal_frame())
            .show(ctx, |ui| {
                let screen = ctx.content_rect();
                ui.set_width(700.0_f32.min(screen.width() - 40.0));
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Settings")
                            .font(theme.font_id())
                            .color(theme.fg),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new("glyph")
                                .font(egui::FontId::monospace(11.0))
                                .color(theme.muted),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    for (section_value, label) in [
                        (SettingsSection::Editor, "Editor"),
                        (SettingsSection::Appearance, "Appearance"),
                        (SettingsSection::Keys, "Keys"),
                    ] {
                        if ui
                            .selectable_label(
                                section == section_value,
                                egui::RichText::new(label).color(if section == section_value {
                                    theme.accent
                                } else {
                                    theme.muted
                                }),
                            )
                            .clicked()
                        {
                            clicked_section = Some(section_value);
                        }
                    }
                });
                ui.add_space(6.0);

                if let Some(action) = capturing {
                    ui.label(
                        egui::RichText::new(format!(
                            "Press a new shortcut for {}. Esc cancels, Backspace resets.",
                            action.label()
                        ))
                        .font(egui::FontId::monospace(12.0))
                        .color(theme.accent),
                    );
                    ui.add_space(6.0);
                }

                let count = match section {
                    SettingsSection::Editor => 3,
                    SettingsSection::Appearance => 3,
                    SettingsSection::Keys => ACTIONS.len(),
                };
                egui::ScrollArea::vertical()
                    .max_height(body_height)
                    .show_rows(ui, row_h, count, |ui, range| {
                        for index in range {
                            let (label, value) = match section {
                                SettingsSection::Editor => match index {
                                    0 => (
                                        "Auto-close HTML/XML/JSX tags".to_string(),
                                        if auto_close { "On" } else { "Off" }.to_string(),
                                    ),
                                    1 => (
                                        "Auto-pair brackets and quotes".to_string(),
                                        if auto_pairs { "On" } else { "Off" }.to_string(),
                                    ),
                                    _ => ("Word wrap".to_string(), word_wrap.to_string()),
                                },
                                SettingsSection::Appearance => match index {
                                    0 => ("Theme".to_string(), self.theme.name.label().to_string()),
                                    1 => (
                                        "Type size".to_string(),
                                        format!("{font_label} ({:.0})", self.theme.font_size),
                                    ),
                                    _ => (
                                        "Reveal settings.json in Explorer".to_string(),
                                        "open".to_string(),
                                    ),
                                },
                                SettingsSection::Keys => {
                                    let action = ACTIONS[index];
                                    (
                                        action.label().to_string(),
                                        self.keybindings.get(action).label(),
                                    )
                                }
                            };
                            let mut job = egui::text::LayoutJob::default();
                            job.append(
                                &label,
                                0.0,
                                egui::text::TextFormat::simple(theme.font_id(), theme.fg),
                            );
                            let response = finder_result_row(
                                ui,
                                job,
                                Some(&value),
                                index == selected,
                                row_h,
                                &theme,
                                accent_soft,
                            );
                            if response.clicked() {
                                clicked_row = Some(index);
                            }
                            if index == selected && scroll_to_selected {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                        }
                    });

                if let Some(note) = &notice {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(note)
                            .font(egui::FontId::monospace(11.0))
                            .color(theme.muted),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    key_hint(ui, &theme, "tab", "section");
                    key_hint(ui, &theme, "↑↓", "select");
                    key_hint(ui, &theme, "↵", "change");
                    key_hint(ui, &theme, "esc", "close");
                });
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(settings_path)
                        .font(egui::FontId::monospace(10.0))
                        .color(theme.muted),
                );
            });

        self.settings_ui.scroll_to_selected = false;
        if let Some(section) = clicked_section {
            self.settings_ui.section = section;
            self.settings_ui.selected = 0;
        }
        if let Some(index) = clicked_row {
            self.settings_ui.selected = index;
            self.activate_settings_row(ctx);
        }
    }

    fn selected_text_single_line(&self) -> Option<String> {
        let (a, b) = self.editor.cursor.range();
        if b <= a {
            return None;
        }
        let text = self.buffer.slice(a, b);
        if text.contains('\n') || text.chars().count() > 200 {
            None
        } else {
            Some(text)
        }
    }

    fn open_find(&mut self) {
        let selected = self.selected_text_single_line();
        self.search.open_find();
        if let Some(selected) = selected {
            self.search.query = selected;
        }
    }

    fn open_replace(&mut self) {
        let selected = self.selected_text_single_line();
        self.search.open_replace();
        if let Some(selected) = selected {
            self.search.query = selected;
        }
    }

    /// Ctrl+P opens files in the workspace; Ctrl+O searches the whole PC;
    /// Ctrl+R lists recent workspaces.
    fn open_finder(&mut self, mode: FinderMode) {
        self.close_problems();
        self.palette.open = false;
        self.save_as.open = false;
        self.file_op.open = false;
        self.settings_ui.open = false;
        self.search.close_all();
        self.finder.mode = mode;
        self.finder.open = true;
        self.finder.query.clear();
        self.finder.selected = 0;
        self.finder.focus = true;
        self.finder.scroll_to_selected = false;
        self.finder_cache = None;
        if matches!(
            mode,
            FinderMode::Files | FinderMode::Global | FinderMode::Recent
        ) {
            // New files/folders should be visible even if the app has been
            // running for hours. The scan is background; old rows stay.
            self.refresh_workspace(false);
        }
        if matches!(mode, FinderMode::Global | FinderMode::Recent) {
            self.start_project_scan_if_stale();
        }
        if mode == FinderMode::Global {
            self.ensure_global_index_fresh();
        }
    }

    /// An absolute or `~`-anchored path that exists, and whether it is a
    /// folder. Relative text is a query, not a path.
    fn typed_path_target(&self) -> Option<(PathBuf, bool)> {
        let raw = self.finder.query.trim();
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
            Some((target, true))
        } else if target.is_file() {
            Some((target, false))
        } else {
            None
        }
    }

    /// `C:\Users\me\dev\app` → `~/dev/app`, for workspace rows.
    fn compact_path(&self, path: &Path) -> String {
        let cleaned = clean_path_display(path).replace('\\', "/");
        if let Some(home) = dirs::home_dir() {
            let home = clean_path_display(&home).replace('\\', "/");
            if let Some(rest) = cleaned.strip_prefix(home.as_str()) {
                let rest = rest.trim_start_matches('/');
                if rest.is_empty() {
                    return "~".to_string();
                }
                return format!("~/{rest}");
            }
        }
        cleaned
    }

    /// True when a folder is worth offering as a workspace: a known project
    /// root, or a folder outside every project (never `project/src/...`).
    fn dir_is_useful(&self, dir: &Path) -> bool {
        if self.projects.iter().any(|project| project == dir) {
            return true;
        }
        !self.projects.iter().any(|project| dir.starts_with(project))
    }

    /// The project root that owns `file`, preferring the current workspace.
    fn nearest_project_root(&self, file: &Path) -> Option<PathBuf> {
        #[cfg(test)]
        eprintln!(
            "TRACE adopt file={:?} workspace={:?} projects={:?} matches={:?}",
            file,
            self.workspace_root,
            self.projects,
            self.projects
                .iter()
                .map(|project| (project.clone(), same_tree(project, file)))
                .collect::<Vec<_>>()
        );
        if let Some(workspace) = &self.workspace_root {
            if same_tree(workspace, file) {
                return Some(workspace.clone());
            }
        }
        self.projects
            .iter()
            .filter(|project| same_tree(project, file))
            .max_by_key(|project| project.components().count())
            .cloned()
            .or_else(|| file.parent().map(Path::to_path_buf))
    }

    /// Open a file found by the global finder, adopting its project so the
    /// next Ctrl+P is scoped correctly.
    fn open_global_file(&mut self, path: PathBuf) {
        let already_here = self
            .workspace_root
            .as_ref()
            .is_some_and(|workspace| same_tree(workspace, &path));
        if !already_here {
            if let Some(root) = self.nearest_project_root(&path) {
                self.set_workspace_no_open(root);
            }
        }
        self.open_file(path);
    }

    /// Native drag-and-drop from Explorer, File Pilot, or anywhere else that
    /// provides a filesystem path.
    fn handle_native_drops(&mut self, ctx: &egui::Context) {
        let (hovered, dropped) = ctx.input(|input| {
            let hovered = input
                .raw
                .hovered_files
                .iter()
                .find_map(|file| file.path.clone());
            let dropped = input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect::<Vec<_>>();
            (hovered, dropped)
        });
        self.drop_hover = hovered;
        if dropped.is_empty() {
            return;
        }
        self.handle_drop_paths(dropped);
    }

    fn handle_drop_paths(&mut self, paths: Vec<PathBuf>) {
        // One action at a time: a folder is the strongest signal (open it as
        // the workspace), otherwise the first real file.
        let mut file = None;
        let mut folder = None;
        for path in paths {
            if path.is_dir() {
                folder = Some(path);
                break;
            }
            if path.is_file() && file.is_none() {
                file = Some(path);
            }
        }
        let Some((path, is_dir)) = folder
            .map(|p| (p, true))
            .or_else(|| file.map(|p| (p, false)))
        else {
            self.error = Some("dropped item no longer exists".to_string());
            return;
        };

        self.drop_hover = None;
        self.finder.open = false;
        self.palette.open = false;
        self.save_as.open = false;
        self.file_op.open = false;
        self.search.close_all();
        self.close_problems();
        self.terminal_focus = false;
        self.error = None;

        if is_dir {
            self.set_workspace(path);
        } else {
            self.open_global_file(path);
        }
    }

    #[cfg(test)]
    fn displayed_drop_hover(&self) -> Option<&PathBuf> {
        self.drop_hover_for_test
            .as_ref()
            .or(self.drop_hover.as_ref())
    }

    #[cfg(not(test))]
    fn displayed_drop_hover(&self) -> Option<&PathBuf> {
        self.drop_hover.as_ref()
    }

    fn show_drop_overlay(&self, ctx: &egui::Context) {
        let Some(path) = self.displayed_drop_hover() else {
            return;
        };
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| clean_path_display(path));
        let name = fit_head(&name, 52);
        let label = if path.is_dir() {
            format!("Drop to open workspace · {name}")
        } else {
            format!("Drop to open · {name}")
        };

        // A single hairline around the whole window — no dimming, no layout
        // shift, and the editor stays readable underneath.
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("glyph-drop-border"),
        ));
        painter.rect_stroke(
            ctx.content_rect().shrink(1.0),
            0.0,
            egui::Stroke::new(1.0, self.theme.accent),
            egui::StrokeKind::Inside,
        );

        egui::Area::new(egui::Id::unique("glyph-drop-pill"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 42.0])
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(self.theme.bg)
                    .stroke(egui::Stroke::new(1.0, self.theme.hairline))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(label)
                                .font(egui::FontId::monospace(12.0))
                                .color(self.theme.fg),
                        );
                    });
            });
    }

    /// Rows for the current mode and query, cached per query.
    ///
    /// Ctrl+P: files in the chosen workspace only.
    /// Ctrl+O: files **and** folders anywhere on the local drives.
    /// Ctrl+R: recent workspaces.
    fn finder_rows(&mut self) -> Arc<Vec<FinderRow>> {
        let query = self.finder.query.clone();
        if let Some((cached, rows)) = &self.finder_cache {
            if *cached == query {
                return Arc::clone(rows);
            }
        }

        let q = query.trim().to_string();
        let mode = self.finder.mode;
        let typed = self.typed_path_target();
        let mut rows: Vec<FinderRow> = Vec::new();

        match mode {
            FinderMode::Files => {
                if let Some(index) = self.workspace.as_ref() {
                    // Folder rows first when searching: a folder name is as
                    // important as a file name, and an empty project container
                    // must not be invisible.
                    if !q.is_empty() {
                        if let Some(root) = self.workspace_root.as_ref() {
                            if let Some(name) = root.file_name() {
                                let name = name.to_string_lossy();
                                if glyph_core::workspace::fuzzy_score(&name, &q).is_some() {
                                    rows.push(FinderRow::Workspace {
                                        display: format!("{name}/"),
                                        path: root.clone(),
                                        score: 10_000,
                                    });
                                }
                            }
                        }
                        for dir in index.search_dirs(&q, 5) {
                            rows.push(FinderRow::Workspace {
                                display: dir.display,
                                path: dir.path,
                                score: dir.score,
                            });
                        }
                    }

                    if q.is_empty() {
                        // No search needed: show the workspace's files,
                        // alphabetically.
                        for file in index.files() {
                            rows.push(FinderRow::File {
                                display: file.display.clone(),
                                path: file.path.clone(),
                                score: 0,
                            });
                            if rows.len() >= FINDER_BROWSE_LIMIT {
                                break;
                            }
                        }
                    } else {
                        for found in index.search_filtered(
                            &q,
                            &self.recent,
                            unix_now(),
                            FINDER_LIMIT,
                            |_| true,
                        ) {
                            rows.push(FinderRow::File {
                                display: found.display,
                                path: found.path,
                                score: found.score,
                            });
                        }
                    }
                }
                if let Some((path, false)) = typed {
                    rows.retain(|row| row.path() != path);
                    rows.insert(
                        0,
                        FinderRow::GoTo {
                            path,
                            is_dir: false,
                        },
                    );
                }
                if !q.is_empty() && rows.is_empty() {
                    rows.push(FinderRow::SearchEverywhere { query: q.clone() });
                }
            }
            FinderMode::Global => {
                if !q.is_empty() {
                    let mut ranked: Vec<(i64, FinderRow)> = Vec::new();
                    let mut push_folder = |bonus: i64, path: PathBuf, display: String| {
                        ranked.push((
                            bonus,
                            FinderRow::Workspace {
                                display: format!("{}/", display.trim_end_matches('/')),
                                path,
                                score: bonus,
                            },
                        ));
                    };

                    // The current workspace is always worth offering.
                    if let Some(workspace) = &self.workspace_root {
                        if workspace.is_dir() {
                            let display = self.compact_path(workspace);
                            if glyph_core::workspace::fuzzy_score(&display, &q).is_some() {
                                push_folder(10_000, workspace.clone(), display);
                            }
                        }
                    }
                    for workspace in &self.recent_workspaces {
                        if !workspace.is_dir() {
                            continue;
                        }
                        let display = self.compact_path(workspace);
                        if glyph_core::workspace::fuzzy_score(&display, &q).is_some() {
                            push_folder(9_000, workspace.clone(), display);
                        }
                    }
                    for project in &self.projects {
                        if !project.is_dir() {
                            continue;
                        }
                        let display = self.compact_path(project);
                        if glyph_core::workspace::fuzzy_score(&display, &q).is_some() {
                            push_folder(8_000, project.clone(), display);
                        }
                    }

                    // Every indexed folder, including empty project containers
                    // and folders whose files are not code/text (node_modules
                    // and other noise were skipped at scan time).
                    for (rank, index) in self
                        .global_index
                        .search_dirs(&q, 40)
                        .into_iter()
                        .enumerate()
                    {
                        let dir = &self.global_index.dirs()[index];
                        // Project interiors are lower-value folder targets
                        // than a project root, but they must stay findable —
                        // empty containers and new folders are common.
                        let interior_penalty = if self.dir_is_useful(&dir.path) {
                            0
                        } else {
                            250
                        };
                        let display = self.compact_path(&dir.path);
                        push_folder(
                            7_000 - rank as i64 * 5 - interior_penalty,
                            dir.path.clone(),
                            display,
                        );
                    }

                    for (rank, index) in self
                        .global_index
                        .search_files(&q, 80)
                        .into_iter()
                        .enumerate()
                    {
                        let file = &self.global_index.files()[index];
                        let mut score = 5_000 - rank as i64 * 5;
                        if self
                            .workspace_root
                            .as_ref()
                            .is_some_and(|root| file.path.starts_with(root))
                        {
                            score += 3_000;
                        }
                        if self.recent.iter().any(|recent| recent.path == file.path) {
                            score += 1_000;
                        }
                        ranked.push((
                            score,
                            FinderRow::File {
                                display: self.compact_path(&file.path),
                                path: file.path.clone(),
                                score,
                            },
                        ));
                    }

                    ranked.sort_by(|(sa, a), (sb, b)| {
                        sb.cmp(sa).then_with(|| a.display().cmp(&b.display()))
                    });
                    rows.extend(ranked.into_iter().map(|(_, row)| row));
                }
                if let Some((path, is_dir)) = typed {
                    rows.retain(|row| row.path() != path);
                    rows.insert(0, FinderRow::GoTo { path, is_dir });
                }
            }
            FinderMode::Recent => {
                if q.is_empty() {
                    for workspace in self.recent_workspaces.iter().take(12) {
                        if !workspace.is_dir() {
                            continue;
                        }
                        rows.push(FinderRow::Workspace {
                            display: self.compact_path(workspace),
                            path: workspace.clone(),
                            score: 0,
                        });
                    }
                } else {
                    for workspace in &self.recent_workspaces {
                        if !workspace.is_dir() {
                            continue;
                        }
                        let display = self.compact_path(workspace);
                        if let Some(score) = glyph_core::workspace::fuzzy_score(&display, &q) {
                            rows.push(FinderRow::Workspace {
                                display,
                                path: workspace.clone(),
                                score,
                            });
                        }
                    }
                    rows.sort_by(|a, b| {
                        b.score()
                            .cmp(&a.score())
                            .then_with(|| a.display().cmp(&b.display()))
                    });
                }
                if let Some((path, true)) = typed {
                    rows.retain(|row| row.path() != path);
                    rows.insert(0, FinderRow::GoTo { path, is_dir: true });
                }
            }
        }

        let mut seen: Vec<PathBuf> = Vec::new();
        rows.retain(|row| {
            let path = row.path();
            if seen.iter().any(|p| p == path) {
                false
            } else {
                seen.push(path.to_path_buf());
                true
            }
        });
        let cap = if mode == FinderMode::Files && query.trim().is_empty() {
            FINDER_BROWSE_LIMIT
        } else {
            FINDER_LIMIT
        };
        rows.truncate(cap);

        let rows = Arc::new(rows);
        self.finder_cache = Some((query, Arc::clone(&rows)));
        rows
    }

    fn finder_activate(&mut self, row: usize) {
        let mode = self.finder.mode;
        let Some(item) = self.finder_rows().get(row).cloned() else {
            return;
        };
        self.finder.open = false;
        match item {
            FinderRow::File { path, .. } => {
                if mode == FinderMode::Global {
                    self.open_global_file(path);
                } else {
                    self.open_file(path);
                }
            }
            FinderRow::Workspace { path, .. } => self.set_workspace(path),
            FinderRow::GoTo { path, is_dir } => {
                if is_dir {
                    self.set_workspace(path);
                } else if mode == FinderMode::Global {
                    self.open_global_file(path);
                } else {
                    self.open_file(path);
                }
            }
            FinderRow::SearchEverywhere { query } => {
                self.open_finder(FinderMode::Global);
                self.finder.query = query;
                self.finder.selected = 0;
                self.finder_cache = None;
            }
        }
    }

    /// Finder keyboard: up/down, Enter does what the mode does, Esc closes.
    fn update_finder(&mut self, ui: &mut egui::Ui) {
        if !self.finder.open {
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.finder.open = false;
            return;
        }

        let count = self.finder_rows().len();
        if count > 0 {
            self.finder.selected = self.finder.selected.min(count - 1);
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                self.finder.selected = (self.finder.selected + 1) % count;
                self.finder.scroll_to_selected = true;
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                self.finder.selected = (self.finder.selected + count - 1) % count;
                self.finder.scroll_to_selected = true;
            }
        }

        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            self.finder_activate(self.finder.selected);
        }
    }

    #[allow(deprecated)]
    fn show_finder(&mut self, ctx: &egui::Context) {
        if !self.finder.open {
            return;
        }
        let rows = self.finder_rows();
        let count = rows.len();
        self.finder.selected = if count == 0 {
            0
        } else {
            self.finder.selected.min(count - 1)
        };

        let focus = self.finder.focus;
        self.finder.focus = false;
        let mode = self.finder.mode;
        let indexing = self.workspace_root.is_some() && self.workspace.is_none();
        let refreshing_workspace =
            mode == FinderMode::Files && self.workspace.is_some() && self.workspace_worker.scanning;
        let has_workspace = self.workspace_root.is_some();
        let global_busy = self.index_worker.busy;
        let global_progress = self.index_worker.progress;
        let hint = match mode {
            FinderMode::Files => match self.workspace_root.as_ref().and_then(|p| p.file_name()) {
                Some(name) => format!("Search {}…", name.to_string_lossy()),
                None => "Search this project…".to_string(),
            },
            FinderMode::Global => "Search files and folders on this PC…".to_string(),
            FinderMode::Recent => "Filter recent projects…".to_string(),
        };
        let enter_label = match mode {
            FinderMode::Global => "open / workspace",
            FinderMode::Recent => "use workspace",
            FinderMode::Files => "open",
        };
        let searching = !self.finder.query.trim().is_empty();

        let theme = self.theme.clone();
        let row_h = (theme.font_size * 1.6).max(30.0);
        let accent_soft = row_accent(&theme);
        let mut clicked: Option<usize> = None;
        let finder = &mut self.finder;

        let frame = theme.modal_frame();
        let area = egui::Modal::default_area(egui::Id::new("glyph-finder"))
            .anchor(egui::Align2::CENTER_TOP, [0.0, 96.0]);
        egui::Modal::new(egui::Id::new("glyph-finder"))
            .area(area)
            .backdrop_color(faded_backdrop(&theme, 150.0, 1.0))
            .frame(frame)
            .show(ctx, |ui| {
                let screen = ctx.content_rect();
                let width = 640.0_f32.min(screen.width() - 40.0);
                ui.set_width(width);

                let field_id = egui::Id::new("glyph-finder-query");
                let focused = ui.memory(|m| m.has_focus(field_id));
                let field_stroke = if focused {
                    egui::Stroke::new(1.0, theme.accent)
                } else {
                    egui::Stroke::new(1.0, theme.hairline)
                };
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(
                        theme.hairline.r(),
                        theme.hairline.g(),
                        theme.hairline.b(),
                        130,
                    ))
                    .stroke(field_stroke)
                    .corner_radius(9)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        let response = ui.add(
                            TextEdit::singleline(&mut finder.query)
                                .id(field_id)
                                .font(theme.font_id())
                                .hint_text(hint)
                                .frame(egui::Frame::NONE)
                                .margin(egui::Margin::ZERO)
                                .desired_width(f32::INFINITY),
                        );
                        if focus {
                            response.request_focus();
                        }
                        if response.changed() {
                            finder.selected = 0;
                            finder.scroll_to_selected = true;
                        }
                    });
                ui.add_space(8.0);

                if indexing && mode == FinderMode::Files {
                    ui.label(
                        egui::RichText::new("Indexing workspace…")
                            .font(egui::FontId::monospace(11.0))
                            .color(theme.muted),
                    );
                    ui.add_space(4.0);
                } else if refreshing_workspace {
                    ui.label(
                        egui::RichText::new("Refreshing workspace…")
                            .font(egui::FontId::monospace(11.0))
                            .color(theme.muted),
                    );
                    ui.add_space(4.0);
                }
                if mode == FinderMode::Global && global_busy {
                    let status = if global_progress == 0 {
                        "Indexing drives…".to_string()
                    } else {
                        format!("Indexing drives… {} files", global_progress)
                    };
                    ui.label(
                        egui::RichText::new(status)
                            .font(egui::FontId::monospace(11.0))
                            .color(theme.muted),
                    );
                    ui.add_space(4.0);
                }

                if count == 0 {
                    let message = match mode {
                        FinderMode::Files => {
                            if searching {
                                "No matches in this project"
                            } else if indexing {
                                // The status line above already explains it.
                                ""
                            } else if has_workspace {
                                "No .py, .java, .md, or .txt files here"
                            } else {
                                "No workspace — press Ctrl+O to choose one"
                            }
                        }
                        FinderMode::Global => {
                            if searching {
                                "No matches on this PC"
                            } else {
                                "Type a name, folder, or path"
                            }
                        }
                        FinderMode::Recent => {
                            if searching {
                                "No matching recent projects"
                            } else {
                                "No recent projects yet"
                            }
                        }
                    };
                    if !message.is_empty() {
                        ui.label(
                            egui::RichText::new(message)
                                .font(egui::FontId::monospace(13.0))
                                .color(theme.muted),
                        );
                    }
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(row_h * 8.0)
                        .show_rows(ui, row_h, count, |ui, range| {
                            let char_w = ui.fonts_mut(|f| f.glyph_width(&theme.font_id(), 'M'));
                            let budget = ((ui.available_width() / char_w).floor() as usize)
                                .saturating_sub(10)
                                .max(16);
                            for row in range {
                                let selected = row == finder.selected;
                                let item = &rows[row];
                                let (job, tag) = match item {
                                    FinderRow::File { display, path, .. } => (
                                        file_result_job(display, &finder.query, &theme, budget),
                                        ext_tag(path),
                                    ),
                                    FinderRow::Workspace { display, .. } => (
                                        workspace_result_job(
                                            display,
                                            &finder.query,
                                            &theme,
                                            budget,
                                        ),
                                        Some("workspace".to_string()),
                                    ),
                                    FinderRow::GoTo { path, is_dir } => {
                                        let mut job = egui::text::LayoutJob::default();
                                        job.append(
                                            "→  ",
                                            0.0,
                                            egui::text::TextFormat::simple(
                                                theme.font_id(),
                                                theme.accent,
                                            ),
                                        );
                                        let shown = clean_path_display(path).replace('\\', "/");
                                        job.append(
                                            &fit_head(&shown, budget),
                                            0.0,
                                            egui::text::TextFormat::simple(
                                                theme.font_id(),
                                                theme.fg,
                                            ),
                                        );
                                        (
                                            job,
                                            Some(if *is_dir {
                                                "workspace".to_string()
                                            } else {
                                                "open".to_string()
                                            }),
                                        )
                                    }
                                    FinderRow::SearchEverywhere { query } => {
                                        let mut job = egui::text::LayoutJob::default();
                                        job.append(
                                            "Search all folders for ",
                                            0.0,
                                            egui::text::TextFormat::simple(
                                                theme.font_id(),
                                                theme.muted,
                                            ),
                                        );
                                        job.append(
                                            &fit_head(
                                                &format!("“{query}”"),
                                                budget.saturating_sub(22),
                                            ),
                                            0.0,
                                            egui::text::TextFormat::simple(
                                                theme.font_id(),
                                                theme.accent,
                                            ),
                                        );
                                        (job, Some("Ctrl+O".to_string()))
                                    }
                                };
                                let response = finder_result_row(
                                    ui,
                                    job,
                                    tag.as_deref(),
                                    selected,
                                    row_h,
                                    &theme,
                                    accent_soft,
                                );
                                if selected && finder.scroll_to_selected {
                                    response.scroll_to_me(Some(egui::Align::Center));
                                }
                                if response.clicked() {
                                    clicked = Some(row);
                                }
                            }
                        });
                    finder.scroll_to_selected = false;
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    key_hint(ui, &theme, "↵", enter_label);
                    key_hint(ui, &theme, "esc", "close");
                });
            });

        if let Some(row) = clicked {
            self.finder.selected = row;
            self.finder_activate(row);
        }
    }

    /// Start indexing a workspace: persist it as recent, clear the previous
    /// index, and scan in the background.
    fn set_workspace(&mut self, root: PathBuf) {
        self.apply_workspace(root, true);
    }

    /// Restore/global-open path: change the workspace without replacing the
    /// buffer that is about to be opened explicitly.
    fn set_workspace_no_open(&mut self, root: PathBuf) {
        self.apply_workspace(root, false);
    }

    fn apply_workspace(&mut self, root: PathBuf, auto_open: bool) {
        self.close_problems();
        if !self.terminal_open {
            // A hidden terminal belongs to the old workspace; the next open
            // should start in the newly chosen one.
            self.terminal = None;
        }
        let root = root.canonicalize().unwrap_or(root);
        let inside = self
            .buffer
            .path()
            .is_some_and(|path| path.starts_with(&root));
        // Re-choosing the workspace you're already in should not restart the
        // scan from scratch — but it must notice files created since the last
        // index, and still honour the "open a file here" promise.
        if self.workspace_root.as_ref() == Some(&root) && self.workspace.is_some() {
            self.workspace_watcher.watch(&root);
            self.refresh_workspace(true);
            if auto_open && !inside {
                let target = self
                    .most_recent_file_under(&root)
                    .or_else(|| self.workspace.as_ref().and_then(first_workspace_file));
                if let Some(path) = target {
                    self.open_file(path);
                }
            }
            return;
        }
        self.workspace_root = Some(root.clone());
        self.workspace = None;
        self.workspace_refreshed_at = Some(Instant::now());
        self.workspace_error = None;
        self.workspace_watcher.watch(&root);
        self.workspace_worker.scan(root.clone());
        self.record_workspace(root.clone());
        self.finder_cache = None;
        self.pending_auto_open = auto_open
            && !self
                .buffer
                .path()
                .is_some_and(|path| path.starts_with(&root));
        // A file we opened here before is the best first file; opening it now
        // avoids waiting for the index scan.
        if self.pending_auto_open {
            if let Some(path) = self.most_recent_file_under(&root) {
                self.open_file(path);
            }
        }
        save_session(self);
    }

    fn note_workspace_file(&mut self, path: &Path) {
        let added = self
            .workspace
            .as_mut()
            .is_some_and(|index| index.add_file(path));
        if added {
            self.finder_cache = None;
        }
    }

    fn most_recent_file_under(&self, root: &Path) -> Option<PathBuf> {
        self.recent
            .iter()
            .find(|entry| entry.path.starts_with(root) && entry.path.is_file())
            .map(|entry| entry.path.clone())
    }

    /// Remember a workspace for the finder's empty state and fuzzy matches.
    fn record_workspace(&mut self, path: PathBuf) {
        let path = path.canonicalize().unwrap_or(path);
        self.recent_workspaces.retain(|known| known != &path);
        self.recent_workspaces.insert(0, path);
        self.recent_workspaces.truncate(WORKSPACE_HISTORY);
        persist_workspaces_in(self.settings_dir.as_deref(), &self.recent_workspaces);
    }

    /// Roots the background project scan walks. An explicit setting wins;
    /// otherwise: the folders around your recent workspaces, plus the usual
    /// project homes.
    #[cfg(not(test))]
    fn project_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = Vec::new();
        if !self.project_roots_setting.is_empty() {
            roots.extend(self.project_roots_setting.iter().map(PathBuf::from));
        } else {
            let home = dirs::home_dir().map(|h| h.canonicalize().unwrap_or(h));
            for workspace in &self.recent_workspaces {
                if let Some(parent) = workspace.parent() {
                    // Never scan the whole home directory or a drive just
                    // because one file happened to sit there.
                    if home.as_ref().is_some_and(|h| parent == h.as_path()) {
                        continue;
                    }
                    if parent.parent().is_none() {
                        continue;
                    }
                    roots.push(parent.to_path_buf());
                }
            }
            if let Some(home) = home {
                for name in [
                    "dev",
                    "projects",
                    "code",
                    "repos",
                    "source",
                    "Desktop",
                    "Documents",
                ] {
                    let path = home.join(name);
                    if path.is_dir() {
                        roots.push(path);
                    }
                }
            }
        }
        roots.retain(|path| path.is_dir());
        let mut canonical: Vec<PathBuf> = roots
            .into_iter()
            .filter_map(|path| path.canonicalize().ok())
            .collect();
        canonical.sort();
        canonical.dedup();
        // Outer roots cover inner ones; scan each tree once.
        canonical.sort_by_key(|path| path.components().count());
        let mut kept: Vec<PathBuf> = Vec::new();
        for root in canonical {
            if kept.iter().any(|outer| root.starts_with(outer)) {
                continue;
            }
            kept.push(root);
        }
        kept
    }

    #[cfg(not(test))]
    fn start_project_scan(&mut self) {
        if self.project_worker.scanning {
            return;
        }
        let roots = self.project_roots();
        if roots.is_empty() {
            return;
        }
        self.project_worker.scan(roots);
        self.projects_scanned_at = Some(Instant::now());
    }

    #[cfg(test)]
    fn start_project_scan(&mut self) {}

    /// Refresh the project list when the picker opens. Five minutes was long
    /// enough that a newly created project visibly failed to appear.
    fn start_project_scan_if_stale(&mut self) {
        let stale = self
            .projects_scanned_at
            .is_none_or(|at| at.elapsed() >= PROJECT_SCAN_MAX_AGE);
        if stale {
            self.start_project_scan();
        }
    }

    fn file_index_cache(&self) -> Option<PathBuf> {
        config_root(self.settings_dir.as_deref()).map(|root| root.join("files.txt"))
    }

    #[cfg(not(test))]
    fn start_global_index(&mut self) {
        if self.index_started {
            return;
        }
        self.index_started = true;
        if let Some(cache) = self.file_index_cache() {
            self.index_worker.start(cache, GLOBAL_INDEX_MAX_AGE);
            self.index_checked_at = Some(Instant::now());
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    fn start_global_index(&mut self) {}

    #[cfg(not(test))]
    fn ensure_global_index_fresh(&mut self) {
        if !self.index_started {
            self.start_global_index();
            return;
        }
        let stale = self
            .index_checked_at
            .is_none_or(|at| at.elapsed() >= GLOBAL_INDEX_MAX_AGE);
        if stale && !self.index_worker.busy {
            if let Some(cache) = self.file_index_cache() {
                self.index_worker.rescan(cache);
            }
            self.index_checked_at = Some(Instant::now());
        }
    }

    #[cfg(test)]
    fn ensure_global_index_fresh(&mut self) {}

    fn rebuild_global_index(&mut self) {
        if self.index_worker.busy {
            return;
        }
        self.index_started = true;
        if let Some(cache) = self.file_index_cache() {
            self.index_worker.rescan(cache);
            self.index_checked_at = Some(Instant::now());
        }
    }

    /// Pick up files created outside the editor without making the finder
    /// flash empty. The old index stays visible until the fresh one lands.
    fn refresh_workspace(&mut self, force: bool) {
        let Some(root) = self.workspace_root.clone() else {
            return;
        };
        if !force
            && self
                .workspace_refreshed_at
                .is_some_and(|at| at.elapsed() < WORKSPACE_REFRESH_GAP)
        {
            return;
        }
        self.workspace_refreshed_at = Some(Instant::now());
        self.workspace_error = None;
        self.workspace_worker.scan(root);
    }

    fn rescan_workspace(&mut self) {
        self.refresh_workspace(true);
    }

    // ---- command palette ----------------------------------------------------

    fn open_palette(&mut self) {
        self.close_problems();
        self.finder.open = false;
        self.file_op.open = false;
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
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .show(ui, |ui| {
                            for (index, entry) in entries.iter().enumerate() {
                                let selected = index == self.palette.selected;
                                let label = entry.label();
                                let hint = entry.hint();
                                let is_file = matches!(entry, PaletteEntry::File(_));
                                let display = label.clone();
                                let response = palette_row(
                                    ui,
                                    |budget| {
                                        if is_file {
                                            file_row_text(&display, &self.theme, selected, budget)
                                        } else {
                                            let mut job = egui::text::LayoutJob::default();
                                            job.append(
                                                &display,
                                                0.0,
                                                egui::text::TextFormat::simple(
                                                    self.theme.font_id(),
                                                    self.theme.fg,
                                                ),
                                            );
                                            job
                                        }
                                    },
                                    selected,
                                    accent_soft,
                                    hint,
                                    &self.theme,
                                );
                                if response.clicked() {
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
        self.finder.open = false;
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

    /// Write now (Ctrl+S, buffer switch, quit). Every write goes through the
    /// one worker queue: the older snapshot is guaranteed to land before this
    /// one, so an explicit flush can never be overwritten by a stale autosave.
    fn flush_save(&mut self) {
        if !self.buffer.dirty() || self.external_conflict.is_some() {
            return;
        }
        // Never overwrite a file another process changed while this buffer
        // was dirty. A clean buffer may reload instead.
        self.check_disk_change();
        if self.external_conflict.is_some() {
            return;
        }
        let Some(path) = self.ensure_save_path() else {
            return;
        };
        let rev = self.enqueue_save(path);
        if let Some((path, result)) = self.save_worker.wait_for(rev) {
            self.finish_save(path, result);
        }
    }

    /// Debounced background save. The rope snapshot is O(1); the disk write
    /// happens off the UI thread.
    fn autosave(&mut self) {
        if !self.buffer.dirty() || self.external_conflict.is_some() {
            return;
        }
        self.check_disk_change();
        if self.external_conflict.is_some() {
            return;
        }
        let Some(path) = self.ensure_save_path() else {
            return;
        };
        self.enqueue_save(path);
    }

    /// Tag a write with a unique id and remember the text revision it came
    /// from, so a stale completion can never mark newer text clean.
    fn enqueue_save(&mut self, path: PathBuf) -> u64 {
        self.save_seq += 1;
        self.save_rev = self.buffer.revision();
        self.save_pending = true;
        let rev = self.save_seq;
        self.save_worker
            .save(path, self.buffer.rope_snapshot(), rev);
        rev
    }

    /// The file's path — or a fresh draft for an untitled buffer, so even an
    /// unnamed scratch buffer is never lost.
    fn ensure_save_path(&mut self) -> Option<PathBuf> {
        if let Some(path) = self.buffer.path() {
            return Some(path.to_path_buf());
        }
        let path = self.draft_path()?;
        self.buffer.set_path(Some(path.clone()));
        self.request_highlight(true);
        save_session(self);
        Some(path)
    }

    fn drafts_dir(&self) -> Option<PathBuf> {
        let base = self
            .settings_dir
            .clone()
            .or_else(|| dirs::config_dir().map(|d| d.join("glyph")))?;
        Some(base.join("drafts"))
    }

    fn draft_path(&self) -> Option<PathBuf> {
        let dir = self.drafts_dir()?;
        std::fs::create_dir_all(&dir).ok()?;
        for n in 1..10_000 {
            let name = if n == 1 {
                "untitled.txt".to_string()
            } else {
                format!("untitled-{n}.txt")
            };
            let path = dir.join(name);
            if !path.exists() {
                return Some(path);
            }
        }
        None
    }

    fn is_draft(&self, path: &Path) -> bool {
        self.drafts_dir().is_some_and(|dir| path.starts_with(dir))
    }

    fn quit(&mut self, ctx: &egui::Context) {
        if self.buffer.dirty() {
            self.flush_save();
            if self.buffer.dirty() {
                return;
            }
        }
        save_session(self);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn open_save_as(&mut self) {
        self.close_problems();
        self.finder.open = false;
        self.palette.open = false;
        self.file_op.open = false;
        self.search.close_all();
        let dir = self.browse_root();
        let name = self
            .buffer
            .path()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled.txt".to_string());
        self.save_as = SaveAsState {
            open: true,
            path: dir.join(name).to_string_lossy().into_owned(),
            focus: true,
        };
    }

    fn default_file_op_directory(&self) -> PathBuf {
        if let Some(root) = self.workspace_root.as_ref().filter(|root| root.is_dir()) {
            if let Some(parent) = self
                .buffer
                .path()
                .and_then(Path::parent)
                .filter(|parent| parent.is_dir() && parent.starts_with(root))
            {
                return parent.to_path_buf();
            }
            return root.clone();
        }
        self.buffer
            .path()
            .and_then(Path::parent)
            .filter(|parent| parent.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.browse_root())
    }

    fn open_file_op(&mut self, kind: FileOpKind) {
        self.close_problems();
        self.finder.open = false;
        self.palette.open = false;
        self.save_as.open = false;
        self.search.close_all();

        let current = self.buffer.path().map(Path::to_path_buf);
        if matches!(kind, FileOpKind::Rename | FileOpKind::Delete) && current.is_none() {
            self.error = Some("no file is open".to_string());
            return;
        }
        // New things land beside the file you're editing when it belongs to
        // the current workspace; otherwise the workspace root wins.
        let directory = self.default_file_op_directory();
        let name = if kind == FileOpKind::Rename {
            current
                .as_deref()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            String::new()
        };
        self.file_op = FileOpState {
            open: true,
            kind,
            name,
            directory,
            focus: true,
            error: None,
        };
    }

    fn file_op_target(&self) -> Option<PathBuf> {
        let raw = self.file_op.name.trim();
        if raw.is_empty() {
            return None;
        }
        let path = PathBuf::from(raw);
        Some(if path.is_absolute() {
            path
        } else {
            self.file_op.directory.join(path)
        })
    }

    fn apply_file_op(&mut self, enter: bool) {
        if self.file_op.kind == FileOpKind::Delete {
            self.delete_current_file();
            return;
        }
        let Some(path) = self.file_op_target() else {
            self.file_op.error = Some("Type a name first".to_string());
            return;
        };
        match self.file_op.kind {
            FileOpKind::NewFile => {
                if path.exists() {
                    self.file_op.error = Some("That path already exists".to_string());
                    return;
                }
                if let Some(parent) = path.parent() {
                    if let Err(error) = std::fs::create_dir_all(parent) {
                        self.file_op.error = Some(error.to_string());
                        return;
                    }
                }
                match std::fs::write(&path, "") {
                    Ok(()) => {
                        self.file_op.open = false;
                        self.open_file(path);
                    }
                    Err(error) => self.file_op.error = Some(error.to_string()),
                }
            }
            FileOpKind::NewFolder => {
                if path.exists() {
                    self.file_op.error = Some("That path already exists".to_string());
                    return;
                }
                match std::fs::create_dir_all(&path) {
                    Ok(()) => {
                        self.global_index.push_dir(path.clone());
                        self.finder_cache = None;
                        self.file_op.open = false;
                        if enter {
                            self.set_workspace(path);
                        } else {
                            self.refresh_workspace(true);
                        }
                    }
                    Err(error) => self.file_op.error = Some(error.to_string()),
                }
            }
            FileOpKind::Rename => {
                let Some(old) = self.buffer.path().map(Path::to_path_buf) else {
                    self.file_op.error = Some("no file is open".to_string());
                    return;
                };
                if path == old {
                    self.file_op.open = false;
                    return;
                }
                if path.exists() {
                    self.file_op.error = Some("That path already exists".to_string());
                    return;
                }
                if !path.parent().is_some_and(Path::is_dir) {
                    self.file_op.error = Some("The destination folder does not exist".to_string());
                    return;
                }
                // Never rename unsaved bytes out from under the buffer.
                self.error = None;
                self.save_to(old.clone());
                if let Some(error) = self.error.clone() {
                    self.file_op.error = Some(error);
                    return;
                }
                match std::fs::rename(&old, &path) {
                    Ok(()) => {
                        let path = path.canonicalize().unwrap_or(path);
                        self.buffer.set_path(Some(path.clone()));
                        self.buffer.set_clean();
                        self.global_index.ensure_file(&path);
                        self.note_workspace_file(&path);
                        self.refresh_workspace(true);
                        self.recent.retain(|entry| entry.path != old);
                        self.record_open(&path);
                        self.request_highlight(true);
                        self.finder_cache = None;
                        save_session(self);
                        self.file_op.open = false;
                    }
                    Err(error) => self.file_op.error = Some(error.to_string()),
                }
            }
            FileOpKind::Delete => self.delete_current_file(),
        }
    }

    fn delete_current_file(&mut self) {
        let Some(path) = self.buffer.path().map(Path::to_path_buf) else {
            self.file_op.error = Some("no file is open".to_string());
            return;
        };
        match trash::delete(&path) {
            Ok(()) => {
                self.recent.retain(|entry| entry.path != path);
                self.buffer = Buffer::from_text("");
                self.editor = EditorState::default();
                self.highlight.spans = None;
                self.last_edit = None;
                self.dirty_at = None;
                self.save_seq = self.save_seq.wrapping_add(1);
                self.save_rev = self.buffer.revision();
                self.finder_cache = None;
                self.refresh_workspace(true);
                save_session(self);
                self.file_op.open = false;
            }
            Err(error) => self.file_op.error = Some(error.to_string()),
        }
    }

    fn update_file_op(&mut self, ui: &mut egui::Ui) {
        if !self.file_op.open {
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.file_op.open = false;
            return;
        }
        let create_and_enter = ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Enter));
        let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        if create_and_enter || enter {
            self.apply_file_op(create_and_enter && self.file_op.kind == FileOpKind::NewFolder);
        }
    }

    #[allow(deprecated)]
    fn show_file_op(&mut self, ctx: &egui::Context) {
        if !self.file_op.open {
            return;
        }
        let focus = self.file_op.focus;
        self.file_op.focus = false;
        let kind = self.file_op.kind;
        let directory = clean_path_display(&self.file_op.directory);
        let delete_path = self
            .buffer
            .path()
            .map(clean_path_display)
            .unwrap_or_else(|| directory.clone());
        let target = self
            .file_op_target()
            .map(|path| clean_path_display(&path))
            .unwrap_or_default();
        let frame = self.theme.modal_frame();
        centered_modal("glyph-file-op", 1.0)
            .backdrop_color(faded_backdrop(&self.theme, 120.0, 1.0))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(520.0);
                Self::search_frame_body(ui, &self.theme, kind.title(), String::new());
                if kind == FileOpKind::Delete {
                    ui.label(
                        egui::RichText::new(delete_path.clone())
                            .font(egui::FontId::monospace(12.0))
                            .color(self.theme.fg),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new("Moves to the Recycle Bin.")
                            .small()
                            .color(self.theme.muted),
                    );
                } else {
                    Self::labeled_input(
                        ui,
                        &self.theme,
                        "glyph-file-op-name",
                        &mut self.file_op.name,
                        match kind {
                            FileOpKind::NewFile => "main.py",
                            FileOpKind::NewFolder => "new folder name",
                            _ => "new name",
                        },
                        focus,
                    );
                    ui.add_space(7.0);
                    let preview = if target.is_empty() {
                        format!("in {directory}")
                    } else {
                        target.clone()
                    };
                    ui.label(
                        egui::RichText::new(preview)
                            .font(egui::FontId::monospace(11.0))
                            .color(self.theme.muted),
                    );
                }
                if let Some(error) = &self.file_op.error {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(error)
                            .font(egui::FontId::monospace(11.0))
                            .color(self.theme.syntax.keyword),
                    );
                }
                ui.add_space(8.0);
                let hint = if kind == FileOpKind::NewFolder {
                    "? create    ctrl+enter create & enter    esc close".to_string()
                } else {
                    format!("? {}    esc close", kind.action())
                };
                ui.label(egui::RichText::new(hint).small().color(self.theme.muted));
            });
    }

    fn duplicate_current_file(&mut self) {
        let Some(path) = self.buffer.path().map(Path::to_path_buf) else {
            self.error = Some("no file is open".to_string());
            return;
        };
        self.error = None;
        self.save_to(path.clone());
        if self.error.is_some() {
            return;
        }
        let Some(parent) = path.parent() else {
            return;
        };
        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".to_string());
        let extension = path
            .extension()
            .map(|extension| format!(".{}", extension.to_string_lossy()))
            .unwrap_or_default();
        let mut candidate = parent.join(format!("{stem} copy{extension}"));
        let mut number = 2;
        while candidate.exists() {
            candidate = parent.join(format!("{stem} copy {number}{extension}"));
            number += 1;
        }
        match std::fs::copy(&path, &candidate) {
            Ok(_) => {
                self.global_index.ensure_file(&candidate);
                self.open_file(candidate);
            }
            Err(error) => self.error = Some(format!("couldn't duplicate: {error}")),
        }
    }

    fn copy_current_path(&mut self, ctx: &egui::Context, relative: bool) {
        let Some(path) = self.buffer.path() else {
            self.error = Some("no file is open".to_string());
            return;
        };
        let shown = if relative {
            let base = self
                .workspace_root
                .as_deref()
                .or_else(|| path.parent())
                .unwrap_or(path);
            match path.strip_prefix(base) {
                Ok(rest) => rest.to_string_lossy().replace('\\', "/"),
                Err(_) => {
                    self.error = Some("file is outside the workspace".to_string());
                    return;
                }
            }
        } else {
            clean_path_display(path)
        };
        ctx.copy_text(shown);
    }

    fn reveal_in_explorer(&mut self) {
        let Some(path) = self
            .buffer
            .path()
            .map(Path::to_path_buf)
            .or_else(|| self.workspace_root.clone())
        else {
            self.error = Some("nothing to reveal".to_string());
            return;
        };
        let shown = clean_path_display(&path);
        let argument = format!("/select,{shown}");
        match std::process::Command::new("explorer.exe")
            .arg(argument)
            .spawn()
        {
            Ok(_) => self.error = None,
            Err(error) => self.error = Some(format!("couldn't open Explorer: {error}")),
        }
    }

    /// Ctrl+Shift+E: run the on-demand check for the current file. Never
    /// automatic, never intrusive — just a transient list of problems.
    fn check_current_file(&mut self) {
        if self.problems.open || self.problems.checking {
            self.close_problems();
            return;
        }
        let Some(path) = self.buffer.path().map(Path::to_path_buf) else {
            self.problems = ProblemsState {
                open: true,
                note: Some("Save the file first (Ctrl+Shift+S)".into()),
                ..Default::default()
            };
            return;
        };
        self.flush_save();
        let path = path.canonicalize().unwrap_or(path);
        if self.is_draft(&path) {
            self.problems = ProblemsState {
                open: true,
                note: Some("Save with a real name and extension first".into()),
                ..Default::default()
            };
            return;
        }
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let custom = self.check_commands.get(&extension).cloned();
        self.check_seq += 1;
        let seq = self.check_seq;
        self.problems = ProblemsState {
            open: true,
            checking: true,
            ..Default::default()
        };
        self.check_worker.check(CheckRequest {
            path: path.clone(),
            text: self.buffer.text(),
            lang: lang_for_path(&path),
            workspace_root: self.workspace_root.clone(),
            custom,
            seq,
        });
    }

    fn check_disk_change(&mut self) {
        if self.external_conflict.is_some() || self.save_pending {
            return;
        }
        let Some(path) = self.buffer.path().map(Path::to_path_buf) else {
            return;
        };
        let Some(stamp) = disk_stamp_of(&path) else {
            return;
        };
        let Some(known) = self.disk_stamp else {
            self.disk_stamp = Some(stamp);
            return;
        };
        if known == stamp {
            return;
        }
        if self.buffer.dirty() {
            self.external_conflict = Some(ExternalConflict { path });
            self.close_problems();
            self.close_lsp();
        } else {
            self.reload_current_from_disk();
        }
    }

    fn reload_current_from_disk(&mut self) {
        let Some(path) = self.buffer.path().map(Path::to_path_buf) else {
            return;
        };
        let caret = self.editor.cursor_head();
        match Buffer::open(&path) {
            Ok(buffer) => {
                self.buffer = buffer;
                self.editor.clear_extra_cursors();
                self.editor.goto_char(caret.min(self.buffer.len_chars()));
                self.save_seq += 1;
                self.save_rev = self.buffer.revision();
                self.save_pending = false;
                self.disk_stamp = disk_stamp_of(&path);
                self.dirty_at = None;
                self.last_edit = None;
                self.highlight.invalidate();
                editor::clear_galleys(&mut self.editor);
                self.find_cache = None;
                self.close_problems();
                self.close_lsp();
                self.external_conflict = None;
                self.error = None;
                self.request_highlight(true);
                save_session(self);
            }
            Err(error) => {
                self.error = Some(format!(
                    "couldn't reload {}: {error}",
                    clean_path_display(&path)
                ));
                self.external_conflict = None;
            }
        }
    }

    fn keep_current_version(&mut self) {
        let Some(path) = self.external_conflict.take().map(|conflict| conflict.path) else {
            return;
        };
        self.disk_stamp = disk_stamp_of(&path);
        self.dirty_at = Some(Instant::now());
    }

    fn update_external_conflict(&mut self, ui: &mut egui::Ui) {
        if self.external_conflict.is_none() {
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::K))
        {
            self.keep_current_version();
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::R)) {
            self.reload_current_from_disk();
        }
    }

    #[allow(deprecated)]
    fn show_external_conflict(&mut self, ctx: &egui::Context) {
        let Some(conflict) = &self.external_conflict else {
            return;
        };
        let theme = self.theme.clone();
        let name = conflict
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| conflict.path.display().to_string());
        top_right_modal("glyph-disk-conflict", 1.0)
            .backdrop_color(faded_backdrop(&theme, 90.0, 1.0))
            .frame(theme.modal_frame())
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.label(
                    egui::RichText::new("File changed on disk")
                        .small()
                        .color(theme.muted),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(name)
                        .font(theme.font_id())
                        .color(theme.fg),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("Reload the file, or keep the version in glyph?")
                        .font(egui::FontId::monospace(12.0))
                        .color(theme.muted),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    key_hint(ui, &theme, "R", "reload");
                    key_hint(ui, &theme, "K", "keep mine");
                    key_hint(ui, &theme, "esc", "keep mine");
                });
            });
    }

    fn close_problems(&mut self) {
        if self.problems.open || self.problems.checking {
            self.problems.open = false;
            self.problems.checking = false;
            self.check_seq += 1;
        }
    }

    fn jump_to_problem(&mut self) {
        let Some(diagnostic) = self.problems.diagnostics.get(self.problems.selected) else {
            return;
        };
        let line = diagnostic
            .line
            .min(self.buffer.line_count().saturating_sub(1));
        let index = self.buffer.char_of(line, diagnostic.column);
        self.editor.goto_char(index);
    }

    fn update_problems(&mut self, ui: &mut egui::Ui) {
        if !self.problems.open {
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.close_problems();
            return;
        }
        let count = self.problems.diagnostics.len();
        if count == 0 {
            return;
        }
        self.problems.selected = self.problems.selected.min(count - 1);
        let mut jump = false;

        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
            self.problems.selected = (self.problems.selected + 1) % count;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
            self.problems.selected = (self.problems.selected + count - 1) % count;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F8)) {
            self.problems.selected = (self.problems.selected + 1) % count;
            jump = true;
        }
        if ui.input_mut(|i| {
            i.consume_key(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::F8,
            )
        }) {
            self.problems.selected = (self.problems.selected + count - 1) % count;
            jump = true;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            self.jump_to_problem();
            // Jumping is the point: get out of the way so the user can type.
            self.problems.open = false;
            return;
        }
        if jump {
            self.jump_to_problem();
        }
    }

    #[allow(deprecated)]
    fn show_problems(&mut self, ctx: &egui::Context) {
        if !self.problems.open {
            return;
        }
        let theme = self.theme.clone();
        let accent_soft = row_accent(&theme);
        let row_h = (theme.font_size * 1.4).max(26.0);
        let file = self
            .buffer
            .path()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".to_string());
        let problems = &self.problems;
        let count = problems.diagnostics.len();
        let selected = problems.selected.min(count.saturating_sub(1));
        let label = match &problems.tool {
            Some(tool) => format!("{file} · {tool}"),
            None if !problems.diagnostics.is_empty() => format!("{file} · syntax"),
            None => file,
        };
        let mut clicked = None;
        let mut hint_note = problems.note.clone();
        if problems.checking {
            hint_note = None;
        }

        let frame = theme.modal_frame();
        top_right_modal("glyph-problems", 1.0)
            .backdrop_color(faded_backdrop(&theme, 90.0, 1.0))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Problems").small().color(theme.muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(label)
                                .font(egui::FontId::monospace(11.0))
                                .color(theme.muted),
                        );
                    });
                });
                ui.add_space(6.0);

                if problems.checking {
                    ui.label(
                        egui::RichText::new("Checking…")
                            .font(egui::FontId::monospace(13.0))
                            .color(theme.muted),
                    );
                } else if problems.diagnostics.is_empty() {
                    ui.label(
                        egui::RichText::new("No problems found")
                            .font(egui::FontId::monospace(13.0))
                            .color(theme.muted),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(8.0 * row_h)
                        .show_rows(ui, row_h, count, |ui, range| {
                            for index in range {
                                let diagnostic = &problems.diagnostics[index];
                                let dot = if diagnostic.severity == Severity::Error {
                                    theme.syntax.keyword
                                } else {
                                    theme.syntax.number
                                };
                                let mut job = egui::text::LayoutJob::default();
                                job.append(
                                    "●  ",
                                    0.0,
                                    egui::text::TextFormat::simple(
                                        egui::FontId::monospace(11.0),
                                        dot,
                                    ),
                                );
                                job.append(
                                    &diagnostic.message,
                                    0.0,
                                    egui::text::TextFormat::simple(theme.font_id(), theme.fg),
                                );
                                let tag =
                                    format!("{}:{}", diagnostic.line + 1, diagnostic.column + 1);
                                let response = finder_result_row(
                                    ui,
                                    job,
                                    Some(&tag),
                                    index == selected,
                                    row_h,
                                    &theme,
                                    accent_soft,
                                );
                                if response.clicked() {
                                    clicked = Some(index);
                                }
                            }
                        });
                }

                if let Some(note) = &hint_note {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(note)
                            .font(egui::FontId::monospace(11.0))
                            .color(theme.muted),
                    );
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    key_hint(ui, &theme, "↵", "jump");
                    key_hint(ui, &theme, "F8", "next");
                    key_hint(ui, &theme, "esc", "close");
                });
            });

        if let Some(index) = clicked {
            self.problems.selected = index;
            self.jump_to_problem();
            self.problems.open = false;
        }
    }

    fn lsp_mode(kind: RequestKind) -> LspMode {
        match kind {
            RequestKind::Definition => LspMode::Definition,
            RequestKind::References => LspMode::References,
            RequestKind::Hover => LspMode::Hover,
            RequestKind::Completion => LspMode::Completion,
        }
    }

    fn lsp_title(&self) -> &'static str {
        match self.lsp_ui.mode {
            LspMode::Hover => "Hover",
            LspMode::Definition => "Definitions",
            LspMode::References => "References",
            LspMode::Completion => "Completions",
        }
    }

    fn close_lsp(&mut self) {
        if self.lsp_ui.open {
            self.lsp_ui = LspUiState::default();
        }
    }

    fn start_lsp_request(&mut self, kind: RequestKind) {
        self.close_problems();
        self.finder.open = false;
        self.palette.open = false;
        self.save_as.open = false;
        self.file_op.open = false;
        self.search.close_all();
        let mode = Self::lsp_mode(kind);
        let Some(path) = self.buffer.path().map(Path::to_path_buf) else {
            self.lsp_ui = LspUiState {
                open: true,
                mode,
                note: Some("Save the file first — language servers need a real path".into()),
                ..Default::default()
            };
            return;
        };
        let Some(language) = Language::for_path(&path) else {
            let extension = path
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or("this file");
            self.lsp_ui = LspUiState {
                open: true,
                mode,
                note: Some(format!("No language server configured for .{extension}")),
                ..Default::default()
            };
            return;
        };
        if self.buffer.len_chars() > LSP_MAX_CHARS {
            self.lsp_ui = LspUiState {
                open: true,
                mode,
                note: Some("File is too large for on-demand language help".into()),
                ..Default::default()
            };
            return;
        }
        let root = self
            .workspace_root
            .as_ref()
            .filter(|root| path.starts_with(root))
            .cloned()
            .or_else(|| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let text = self.buffer.text();
        let range = self.editor.cursor.range();
        let position = lsp::position_for(&self.buffer, self.editor.cursor_head());
        let context = RequestContext {
            path: path.clone(),
            range,
            position,
        };
        self.lsp_ui = LspUiState {
            open: true,
            mode,
            loading: true,
            context: Some(context),
            started: Some(Instant::now()),
            focus: true,
            ..Default::default()
        };
        match self
            .lsp
            .request(language, &root, &path, &text, range, position, kind)
        {
            Ok(id) => self.lsp_ui.request_id = Some(id),
            Err(error) => {
                self.lsp_ui.loading = false;
                self.lsp_ui.note = Some(error);
            }
        }
    }

    fn poll_lsp(&mut self) {
        for event in self.lsp.poll() {
            match event {
                LspEvent::Result {
                    id,
                    kind,
                    context,
                    result,
                } => {
                    if self.lsp_ui.open && self.lsp_ui.request_id == Some(id) {
                        self.apply_lsp_result(kind, context, result);
                    }
                }
                LspEvent::Error { id, message } => {
                    if self.lsp_ui.open && (id.is_none() || self.lsp_ui.request_id == id) {
                        self.lsp_ui.loading = false;
                        self.lsp_ui.note = Some(message);
                    }
                }
            }
        }
    }

    fn apply_lsp_result(&mut self, kind: RequestKind, context: RequestContext, result: LspResult) {
        self.lsp_ui.context = Some(context);
        self.lsp_ui.loading = false;
        self.lsp_ui.note = None;
        match result {
            LspResult::Locations(locations) => {
                if kind == RequestKind::Definition && locations.len() == 1 {
                    let location = locations[0].clone();
                    self.close_lsp();
                    self.open_lsp_location(&location);
                    return;
                }
                if locations.is_empty() {
                    self.lsp_ui.note = Some(match kind {
                        RequestKind::Definition => "No definition found".into(),
                        _ => "No references found".into(),
                    });
                    return;
                }
                self.lsp_ui.items = locations
                    .into_iter()
                    .map(|location| LspListItem {
                        label: lsp_location_label(&location),
                        detail: Some(location.path.display().to_string()),
                        location: Some(location),
                        insert: None,
                        edit_range: None,
                    })
                    .collect();
                self.lsp_ui.selected = 0;
            }
            LspResult::Hover(text) => {
                self.lsp_ui.hover = text;
                if self.lsp_ui.hover.is_none() {
                    self.lsp_ui.note = Some("No hover information".into());
                }
            }
            LspResult::Completions(items) => {
                if items.is_empty() {
                    self.lsp_ui.note = Some("No completions".into());
                    return;
                }
                self.lsp_ui.items = items
                    .into_iter()
                    .map(|item| LspListItem {
                        label: item.label,
                        detail: item.detail,
                        location: None,
                        insert: Some(item.insert),
                        edit_range: item.edit_range,
                    })
                    .collect();
                self.lsp_ui.selected = 0;
            }
            LspResult::Error(message) => self.lsp_ui.note = Some(message),
        }
    }

    fn open_lsp_location(&mut self, location: &LspLocation) {
        let path = location.path.clone();
        if self.buffer.path() != Some(path.as_path()) {
            let in_workspace = self
                .workspace_root
                .as_ref()
                .is_some_and(|root| path.starts_with(root));
            if in_workspace {
                self.open_file(path.clone());
            } else {
                self.open_global_file(path.clone());
            }
            if self.buffer.path() != Some(path.as_path()) {
                return;
            }
        }
        let index = lsp::char_for(&self.buffer, location.start);
        self.editor.clear_extra_cursors();
        self.editor.goto_char(index);
        self.close_problems();
    }

    fn visible_lsp_items(&self) -> Vec<usize> {
        lsp_visible_indices(&self.lsp_ui.items, &self.lsp_ui.query)
    }

    fn activate_lsp_item(&mut self) {
        let visible = self.visible_lsp_items();
        let Some(index) = visible.get(self.lsp_ui.selected).copied() else {
            return;
        };
        let Some(item) = self.lsp_ui.items.get(index).cloned() else {
            return;
        };
        if item.insert.is_some() {
            self.insert_lsp_completion(&item);
        } else if let Some(location) = item.location {
            self.close_lsp();
            self.open_lsp_location(&location);
        }
    }

    fn insert_lsp_completion(&mut self, item: &LspListItem) {
        let Some(context) = self.lsp_ui.context.clone() else {
            self.close_lsp();
            return;
        };
        if self.buffer.path() != Some(context.path.as_path()) {
            self.close_lsp();
            return;
        }
        let Some(insert) = item.insert.as_deref() else {
            self.close_lsp();
            return;
        };
        let len = self.buffer.len_chars();
        let (mut start, mut end) = if let Some((edit_start, edit_end)) = item.edit_range {
            (
                lsp::char_for(&self.buffer, edit_start),
                lsp::char_for(&self.buffer, edit_end),
            )
        } else if context.range.1 > context.range.0 {
            context.range
        } else {
            let caret = context.range.1.min(len);
            let mut word_start = caret;
            while word_start > 0 {
                let previous = self.buffer.char_at(word_start - 1);
                if previous.is_some_and(|ch| ch.is_alphanumeric() || ch == '_' || ch == '$') {
                    word_start -= 1;
                } else {
                    break;
                }
            }
            (word_start, caret)
        };
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        start = start.min(len);
        end = end.min(len).max(start);
        self.buffer.edit(start, end, insert);
        self.save_seq += 1;
        self.highlight.invalidate();
        editor::clear_galleys(&mut self.editor);
        self.editor.clear_extra_cursors();
        self.editor.goto_char(start + insert.chars().count());
        self.last_edit = Some(Instant::now());
        self.dirty_at = Some(Instant::now());
        self.find_cache = None;
        if self.problems.open || self.problems.checking {
            self.close_problems();
        }
        self.close_lsp();
    }

    fn update_lsp(&mut self, ui: &mut egui::Ui) {
        if !self.lsp_ui.open {
            return;
        }
        if self.finder.open
            || self.palette.open
            || self.save_as.open
            || self.file_op.open
            || self.problems.open
            || self.search.any_open()
        {
            self.close_lsp();
            return;
        }
        if self.lsp_ui.loading
            && self
                .lsp_ui
                .started
                .is_some_and(|started| started.elapsed() >= LSP_TIMEOUT)
        {
            self.lsp_ui.loading = false;
            self.lsp_ui.note = Some("Language server did not respond".into());
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.close_lsp();
            return;
        }
        if self.lsp_ui.mode == LspMode::Hover {
            return;
        }
        let count = self.visible_lsp_items().len();
        if count > 0 {
            self.lsp_ui.selected = self.lsp_ui.selected.min(count - 1);
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                self.lsp_ui.selected = (self.lsp_ui.selected + 1) % count;
                self.lsp_ui.scroll_to_selected = true;
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                self.lsp_ui.selected = (self.lsp_ui.selected + count - 1) % count;
                self.lsp_ui.scroll_to_selected = true;
            }
            if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
                || (self.lsp_ui.mode == LspMode::Completion
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)))
            {
                self.activate_lsp_item();
            }
        }
    }

    #[allow(deprecated)]
    fn show_lsp(&mut self, ctx: &egui::Context) {
        if !self.lsp_ui.open {
            return;
        }
        let theme = self.theme.clone();
        let title = self.lsp_title();
        if self.lsp_ui.mode == LspMode::Hover {
            let text = self.lsp_ui.hover.clone();
            let loading = self.lsp_ui.loading;
            let note = self.lsp_ui.note.clone();
            top_right_modal("glyph-lsp-hover", 1.0)
                .backdrop_color(faded_backdrop(&theme, 90.0, 1.0))
                .frame(theme.modal_frame())
                .show(ctx, |ui| {
                    ui.set_width(520.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(title).small().color(theme.muted));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new("language server")
                                    .font(egui::FontId::monospace(11.0))
                                    .color(theme.muted),
                            );
                        });
                    });
                    ui.add_space(6.0);
                    if loading {
                        ui.label(
                            egui::RichText::new("Asking the language server…")
                                .font(egui::FontId::monospace(13.0))
                                .color(theme.muted),
                        );
                    } else if let Some(text) = &text {
                        egui::ScrollArea::vertical()
                            .max_height(360.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(text)
                                            .font(egui::FontId::monospace(13.0))
                                            .color(theme.fg),
                                    )
                                    .wrap(),
                                );
                            });
                    } else if let Some(note) = &note {
                        ui.label(
                            egui::RichText::new(note)
                                .font(egui::FontId::monospace(13.0))
                                .color(theme.muted),
                        );
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        key_hint(ui, &theme, "esc", "close");
                    });
                });
            return;
        }

        let items = self.lsp_ui.items.clone();
        let mut query = self.lsp_ui.query.clone();
        let mut selected = self.lsp_ui.selected;
        let loading = self.lsp_ui.loading;
        let note = self.lsp_ui.note.clone();
        let mode = self.lsp_ui.mode;
        let focus = self.lsp_ui.focus;
        let mut scroll_to_selected = self.lsp_ui.scroll_to_selected;
        self.lsp_ui.focus = false;
        let visible = lsp_visible_indices(&items, &query);
        let count = visible.len();
        if count == 0 {
            selected = 0;
        } else {
            selected = selected.min(count - 1);
        }
        let row_h = (theme.font_size * 1.6).max(30.0);
        let accent_soft = row_accent(&theme);
        let mut clicked = None;
        let frame = theme.modal_frame();
        let area = egui::Modal::default_area(egui::Id::new("glyph-lsp"))
            .anchor(egui::Align2::CENTER_TOP, [0.0, 96.0]);
        egui::Modal::new(egui::Id::new("glyph-lsp"))
            .area(area)
            .backdrop_color(faded_backdrop(&theme, 150.0, 1.0))
            .frame(frame)
            .show(ctx, |ui| {
                let screen = ctx.content_rect();
                ui.set_width(640.0_f32.min(screen.width() - 40.0));
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(title).small().color(theme.muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let status = if loading {
                            "asking…".to_string()
                        } else {
                            format!("{count} result{}", if count == 1 { "" } else { "s" })
                        };
                        ui.label(
                            egui::RichText::new(status)
                                .font(egui::FontId::monospace(11.0))
                                .color(theme.muted),
                        );
                    });
                });
                ui.add_space(6.0);

                if mode == LspMode::Completion {
                    let field_id = egui::Id::new("glyph-lsp-query");
                    let focused = ui.memory(|m| m.has_focus(field_id));
                    let field_stroke = if focused {
                        egui::Stroke::new(1.0, theme.accent)
                    } else {
                        egui::Stroke::new(1.0, theme.hairline)
                    };
                    egui::Frame::NONE
                        .fill(Color32::from_rgba_unmultiplied(
                            theme.hairline.r(),
                            theme.hairline.g(),
                            theme.hairline.b(),
                            130,
                        ))
                        .stroke(field_stroke)
                        .corner_radius(9)
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            let response = ui.add(
                                TextEdit::singleline(&mut query)
                                    .id(field_id)
                                    .font(theme.font_id())
                                    .hint_text("Filter completions…")
                                    .frame(egui::Frame::NONE)
                                    .margin(egui::Margin::ZERO)
                                    .desired_width(f32::INFINITY),
                            );
                            if focus || focused {
                                response.request_focus();
                            }
                            if response.changed() {
                                selected = 0;
                                scroll_to_selected = true;
                            }
                        });
                    ui.add_space(8.0);
                }

                if loading {
                    ui.label(
                        egui::RichText::new("Waiting for the language server…")
                            .font(egui::FontId::monospace(13.0))
                            .color(theme.muted),
                    );
                } else if count == 0 {
                    let message = note.clone().unwrap_or_else(|| {
                        if mode == LspMode::Completion {
                            "No matching completions".to_string()
                        } else {
                            "No results".to_string()
                        }
                    });
                    ui.label(
                        egui::RichText::new(message)
                            .font(egui::FontId::monospace(13.0))
                            .color(theme.muted),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(10.0 * row_h)
                        .show_rows(ui, row_h, count, |ui, range| {
                            for visible_index in range {
                                let index = visible[visible_index];
                                let item = &items[index];
                                let mut job = egui::text::LayoutJob::default();
                                job.append(
                                    &item.label,
                                    0.0,
                                    egui::text::TextFormat::simple(theme.font_id(), theme.fg),
                                );
                                if let Some(detail) = &item.detail {
                                    if mode != LspMode::Completion {
                                        job.append(
                                            "   ",
                                            0.0,
                                            egui::text::TextFormat::simple(
                                                egui::FontId::monospace(11.0),
                                                theme.muted,
                                            ),
                                        );
                                        job.append(
                                            detail,
                                            0.0,
                                            egui::text::TextFormat::simple(
                                                egui::FontId::monospace(11.0),
                                                theme.muted,
                                            ),
                                        );
                                    }
                                }
                                let tag = if mode == LspMode::Completion {
                                    item.detail.as_deref()
                                } else {
                                    None
                                };
                                let response = finder_result_row(
                                    ui,
                                    job,
                                    tag,
                                    visible_index == selected,
                                    row_h,
                                    &theme,
                                    accent_soft,
                                );
                                if response.clicked() {
                                    clicked = Some(visible_index);
                                }
                                if visible_index == selected && scroll_to_selected {
                                    response.scroll_to_me(Some(egui::Align::Center));
                                }
                            }
                        });
                }

                if let Some(note) = &note {
                    if !loading && count > 0 {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(note)
                                .font(egui::FontId::monospace(11.0))
                                .color(theme.muted),
                        );
                    }
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if count > 0 && !loading {
                        key_hint(ui, &theme, "↵", "open");
                        key_hint(ui, &theme, "↑↓", "select");
                        if mode == LspMode::Completion {
                            key_hint(ui, &theme, "type", "filter");
                        }
                    }
                    key_hint(ui, &theme, "esc", "close");
                });
            });
        self.lsp_ui.query = query;
        self.lsp_ui.selected = selected;
        self.lsp_ui.scroll_to_selected = false;
        if let Some(index) = clicked {
            self.lsp_ui.selected = index;
            self.activate_lsp_item();
        }
    }

    /// Ctrl+`: show or hide the terminal drawer; the shell process is kept
    /// alive while hidden.
    fn toggle_terminal(&mut self, ctx: &egui::Context) {
        if self.terminal_open {
            self.terminal_open = false;
            self.terminal_focus = false;
            return;
        }
        self.search.close_all();
        self.palette.open = false;
        self.finder.open = false;
        self.save_as.open = false;
        self.close_problems();
        self.close_lsp();
        self.settings_ui.open = false;
        if self.terminal.as_ref().is_some_and(TerminalState::exited) {
            self.terminal = None;
        }
        if self.terminal.is_none() {
            self.spawn_terminal(ctx);
        }
        self.terminal_open = self.terminal.is_some();
        self.terminal_focus = self.terminal_open;
    }

    fn spawn_terminal(&mut self, ctx: &egui::Context) {
        let cwd = PathBuf::from(clean_path_display(&self.browse_root()));
        self.spawn_terminal_at(cwd, ctx);
    }

    fn spawn_terminal_at(&mut self, cwd: PathBuf, ctx: &egui::Context) {
        match TerminalState::spawn(&cwd, self.terminal_shell.clone(), 24, 80, ctx.clone()) {
            Ok(terminal) => {
                self.terminal = Some(terminal);
                self.error = None;
            }
            Err(error) => {
                self.terminal = None;
                self.error = Some(format!("terminal: {error}"));
            }
        }
    }

    fn restart_terminal(&mut self, ctx: &egui::Context) {
        self.search.close_all();
        self.palette.open = false;
        self.finder.open = false;
        self.save_as.open = false;
        self.close_problems();
        self.settings_ui.open = false;
        self.terminal = None;
        self.spawn_terminal(ctx);
        self.terminal_open = self.terminal.is_some();
        self.terminal_focus = self.terminal_open;
    }

    /// New shell in the current file's folder (falls back to the workspace).
    fn open_terminal_here(&mut self, ctx: &egui::Context) {
        self.search.close_all();
        self.palette.open = false;
        self.finder.open = false;
        self.save_as.open = false;
        self.close_problems();
        self.settings_ui.open = false;
        let cwd = self
            .buffer
            .path()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .map(|path| PathBuf::from(clean_path_display(&path)))
            .unwrap_or_else(|| PathBuf::from(clean_path_display(&self.browse_root())));
        self.terminal = None;
        self.spawn_terminal_at(cwd, ctx);
        self.terminal_open = self.terminal.is_some();
        self.terminal_focus = self.terminal_open;
    }

    fn handle_terminal_input(&mut self, ui: &mut egui::Ui) {
        if !self.terminal_open || !self.terminal_focus {
            return;
        }
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.handle_input(ui);
        }
    }

    fn terminal_panel(&mut self, ui: &mut egui::Ui) {
        if !self.terminal_open {
            return;
        }
        let max_height = (ui.available_height() - 120.0).max(120.0);
        self.terminal_height = self.terminal_height.clamp(120.0, max_height);
        let theme = self.theme.clone();
        let focused = self.terminal_focus;
        let mut clicked = false;
        let mut save_height = false;

        egui::Panel::bottom("glyph-terminal")
            .exact_size(self.terminal_height)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(theme.bg))
            .show(ui, |ui| {
                let (handle_rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 7.0),
                    egui::Sense::drag(),
                );
                if response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                }
                if response.dragged() {
                    self.terminal_height =
                        (self.terminal_height - response.drag_delta().y).clamp(120.0, max_height);
                }
                if response.drag_stopped() {
                    save_height = true;
                }
                ui.painter().hline(
                    handle_rect.x_range(),
                    handle_rect.center().y,
                    egui::Stroke::new(
                        1.0,
                        if focused {
                            theme.accent
                        } else {
                            theme.hairline
                        },
                    ),
                );

                if self.terminal.as_ref().is_some_and(TerminalState::exited) {
                    ui.label(
                        egui::RichText::new("Shell exited — palette: Restart terminal")
                            .font(egui::FontId::monospace(11.0))
                            .color(theme.muted),
                    );
                }

                if let Some(terminal) = self.terminal.as_mut() {
                    terminal.poll();
                    clicked = terminal.show(ui, &theme, focused);
                } else {
                    ui.label(
                        egui::RichText::new("Terminal unavailable")
                            .font(egui::FontId::monospace(13.0))
                            .color(theme.muted),
                    );
                }
            });

        if clicked {
            self.terminal_focus = true;
            self.close_problems();
        }
        if save_height {
            save_settings(self);
        }
    }

    fn save_to(&mut self, path: PathBuf) {
        let rev = self.enqueue_save(path);
        if let Some((path, result)) = self.save_worker.wait_for(rev) {
            self.finish_save(path, result);
        }
    }

    /// Apply a completed write: path, clean state, recents, session.
    fn finish_save(&mut self, path: PathBuf, result: std::io::Result<()>) {
        self.save_pending = false;
        match result {
            Ok(()) => {
                let path = path.canonicalize().unwrap_or(path);
                self.buffer.set_path(Some(path.clone()));
                self.buffer.set_clean();
                self.disk_stamp = disk_stamp_of(&path);
                self.error = None;
                self.global_index.ensure_file(&path);
                self.finder_cache = None;
                if !self.is_draft(&path) {
                    self.record_open(&path);
                }
                self.request_highlight(true);
                save_session(self);
            }
            Err(e) => {
                self.error = Some(format!("couldn't save {}: {e}", clean_path_display(&path)));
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
            let path = PathBuf::from(path);
            self.save_to(path.clone());
            if self.buffer.path() == Some(path.as_path()) {
                self.note_workspace_file(&path);
            }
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

    /// Invisible resize hit-zones. Delegating to the OS resize loop via
    /// `BeginResize` is much smoother than changing the window size frame by
    /// frame, and it keeps the borderless design unchanged.
    #[allow(deprecated)]
    fn window_edge_resize(&self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
            return;
        }
        let screen = ctx.content_rect();
        let edge = 4.0;
        let corner = 10.0;
        let zones = [
            (
                egui::Rect::from_min_max(
                    egui::pos2(screen.left(), screen.top()),
                    egui::pos2(screen.right(), screen.top() + edge),
                ),
                egui::ResizeDirection::North,
                egui::CursorIcon::ResizeNorth,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(screen.left(), screen.bottom() - edge),
                    egui::pos2(screen.right(), screen.bottom()),
                ),
                egui::ResizeDirection::South,
                egui::CursorIcon::ResizeSouth,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(screen.left(), screen.top()),
                    egui::pos2(screen.left() + edge, screen.bottom()),
                ),
                egui::ResizeDirection::West,
                egui::CursorIcon::ResizeWest,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(screen.right() - edge, screen.top()),
                    egui::pos2(screen.right(), screen.bottom()),
                ),
                egui::ResizeDirection::East,
                egui::CursorIcon::ResizeEast,
            ),
            (
                egui::Rect::from_min_max(
                    screen.min,
                    egui::pos2(screen.left() + corner, screen.top() + corner),
                ),
                egui::ResizeDirection::NorthWest,
                egui::CursorIcon::ResizeNorthWest,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(screen.right() - corner, screen.top()),
                    egui::pos2(screen.right(), screen.top() + corner),
                ),
                egui::ResizeDirection::NorthEast,
                egui::CursorIcon::ResizeNorthEast,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(screen.left(), screen.bottom() - corner),
                    egui::pos2(screen.left() + corner, screen.bottom()),
                ),
                egui::ResizeDirection::SouthWest,
                egui::CursorIcon::ResizeSouthWest,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(screen.right() - corner, screen.bottom() - corner),
                    screen.max,
                ),
                egui::ResizeDirection::SouthEast,
                egui::CursorIcon::ResizeSouthEast,
            ),
        ];

        for (index, (rect, direction, cursor)) in zones.into_iter().enumerate() {
            egui::Area::new(egui::Id::new(("glyph-window-resize", index)))
                .order(egui::Order::Foreground)
                .fixed_pos(rect.min)
                .show(ctx, |ui| {
                    let (_, response) = ui.allocate_exact_size(rect.size(), egui::Sense::drag());
                    if response.hovered() {
                        ui.ctx().set_cursor_icon(cursor);
                    }
                    if response.drag_started() {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
                    }
                });
        }
    }

    /// Borderless windows have no title bar; this invisible strip is the
    /// grab handle (and double-click maximises). Twelve pixels of calm — no
    /// separator line, so it reads as empty space.
    fn drag_strip(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("glyph-drag")
            .exact_size(12.0)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(self.theme.bg))
            .show(ui, |ui| {
                let response = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 12.0),
                    egui::Sense::click_and_drag(),
                );
                if response.1.drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if response.1.double_clicked() {
                    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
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

    pub(crate) fn editor_max_line_chars(&self) -> usize {
        self.editor.max_line_chars_for_test()
    }

    pub(crate) fn editor_scroll_x(&self) -> f32 {
        self.editor.scroll_x_for_test()
    }

    pub(crate) fn editor_wrap_rows(&self) -> usize {
        self.editor.wrap_rows_for_test()
    }

    pub(crate) fn editor_word_wrap(&self) -> bool {
        self.editor.word_wrap_enabled()
    }

    pub(crate) fn cursor_count(&self) -> usize {
        self.editor.cursor_count()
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

    pub(crate) fn finder_open(&self) -> bool {
        self.finder.open
    }

    pub(crate) fn problems_open(&self) -> bool {
        self.problems.open
    }

    pub(crate) fn problems_count(&self) -> usize {
        self.problems.diagnostics.len()
    }

    pub(crate) fn problems_first_line(&self) -> Option<usize> {
        self.problems
            .diagnostics
            .first()
            .map(|diagnostic| diagnostic.line)
    }

    pub(crate) fn set_terminal_for_test(&mut self, terminal: TerminalState) {
        self.terminal = Some(terminal);
        self.terminal_open = true;
        self.terminal_focus = true;
    }

    pub(crate) fn terminal_open(&self) -> bool {
        self.terminal_open
    }

    pub(crate) fn feed_terminal_for_test(&mut self, bytes: &[u8]) {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.feed_for_test(bytes);
        }
    }

    pub(crate) fn terminal_captured(&self) -> Vec<u8> {
        self.terminal
            .as_ref()
            .map(|terminal| terminal.captured_for_test().to_vec())
            .unwrap_or_default()
    }

    pub(crate) fn terminal_contents_for_test(&self) -> String {
        self.terminal
            .as_ref()
            .map(TerminalState::contents_for_test)
            .unwrap_or_default()
    }

    pub(crate) fn finder_results(&mut self) -> Vec<String> {
        self.finder_rows().iter().map(FinderRow::display).collect()
    }

    pub(crate) fn set_finder_query(&mut self, query: &str) {
        self.finder.query = query.to_string();
        self.finder.selected = 0;
        self.finder_cache = None;
    }

    pub(crate) fn find_open(&self) -> bool {
        self.search.find_open
    }

    pub(crate) fn save_as_open(&self) -> bool {
        self.save_as.open
    }

    pub(crate) fn set_save_as_path(&mut self, path: &str) {
        self.save_as.path = path.to_string();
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

    #[cfg(test)]
    pub(crate) fn settings_open_for_test(&self) -> bool {
        self.settings_ui.open
    }

    #[cfg(test)]
    pub(crate) fn auto_close_tags_for_test(&self) -> bool {
        self.auto_close_tags
    }

    #[cfg(test)]
    pub(crate) fn begin_key_capture_for_test(&mut self, action_id: &str) -> bool {
        let Some((index, action)) = ACTIONS
            .iter()
            .enumerate()
            .find(|(_, action)| action.id() == action_id)
            .map(|(index, action)| (index, *action))
        else {
            return false;
        };
        self.settings_ui.open = true;
        self.settings_ui.section = SettingsSection::Keys;
        self.settings_ui.selected = index;
        self.settings_ui.scroll_to_selected = true;
        self.settings_ui.capturing = Some(action);
        true
    }

    #[cfg(test)]
    pub(crate) fn keybinding_label_for_test(&self, action_id: &str) -> Option<String> {
        ACTIONS
            .iter()
            .find(|action| action.id() == action_id)
            .map(|action| self.keybindings.get(*action).label())
    }

    #[cfg(test)]
    pub(crate) fn set_selection_for_test(&mut self, anchor: usize, head: usize) {
        self.editor.select_range(anchor, head);
    }

    #[cfg(test)]
    pub(crate) fn find_query_for_test(&self) -> String {
        self.search.query.clone()
    }

    #[cfg(test)]
    pub(crate) fn search_open_for_test(&self) -> bool {
        self.search.any_open()
    }

    #[cfg(test)]
    pub(crate) fn check_disk_for_test(&mut self) {
        self.check_disk_change();
    }

    #[cfg(test)]
    pub(crate) fn external_conflict_open(&self) -> bool {
        self.external_conflict.is_some()
    }

    #[cfg(test)]
    pub(crate) fn reload_disk_for_test(&mut self) {
        self.reload_current_from_disk();
    }

    #[cfg(test)]
    pub(crate) fn lsp_overlay_open(&self) -> bool {
        self.lsp_ui.open
    }

    #[cfg(test)]
    pub(crate) fn lsp_overlay_note(&self) -> Option<String> {
        self.lsp_ui.note.clone()
    }

    #[cfg(test)]
    pub(crate) fn set_lsp_completion_for_test(&mut self, items: &[(&str, &str)]) {
        let Some(path) = self.buffer.path().map(Path::to_path_buf) else {
            return;
        };
        let range = self.editor.cursor.range();
        let position = lsp::position_for(&self.buffer, self.editor.cursor_head());
        self.lsp_ui = LspUiState {
            open: true,
            mode: LspMode::Completion,
            context: Some(RequestContext {
                path,
                range,
                position,
            }),
            items: items
                .iter()
                .map(|(label, insert)| LspListItem {
                    label: (*label).to_string(),
                    detail: None,
                    location: None,
                    insert: Some((*insert).to_string()),
                    edit_range: None,
                })
                .collect(),
            focus: false,
            ..Default::default()
        };
    }

    pub(crate) fn theme_name(&self) -> ThemeName {
        self.theme.name
    }

    pub(crate) fn font_size(&self) -> f32 {
        self.theme.font_size
    }

    pub(crate) fn start_workspace_for_test(&mut self, root: PathBuf) {
        self.set_workspace_no_open(root);
    }

    pub(crate) fn workspace_ready(&self) -> bool {
        self.workspace.is_some()
    }

    pub(crate) fn workspace_has_file(&self, name: &str) -> bool {
        self.workspace.as_ref().is_some_and(|index| {
            index
                .files()
                .iter()
                .any(|file| file.display.ends_with(name))
        })
    }

    pub(crate) fn workspace_root_path(&self) -> Option<PathBuf> {
        self.workspace_root.clone()
    }

    pub(crate) fn set_projects_for_test(&mut self, projects: Vec<PathBuf>) {
        self.projects = projects
            .into_iter()
            .map(|path| path.canonicalize().unwrap_or(path))
            .collect();
        self.finder_cache = None;
    }

    pub(crate) fn projects_for_test(&self) -> &[PathBuf] {
        &self.projects
    }

    pub(crate) fn set_global_index_for_test(&mut self, paths: Vec<PathBuf>) {
        self.global_index = GlobalIndex::from_paths(paths);
        self.finder_cache = None;
    }

    pub(crate) fn set_global_dirs_for_test(&mut self, dirs: Vec<PathBuf>) {
        self.global_index = GlobalIndex::default();
        self.global_index.extend_dirs(dirs);
        self.finder_cache = None;
    }

    pub(crate) fn finder_query_text(&self) -> String {
        self.finder.query.clone()
    }

    pub(crate) fn finder_mode_global(&self) -> bool {
        self.finder.mode == FinderMode::Global
    }

    pub(crate) fn new_file_for_test(&mut self) {
        self.open_file_op(FileOpKind::NewFile);
    }

    pub(crate) fn new_folder_for_test(&mut self) {
        self.open_file_op(FileOpKind::NewFolder);
    }

    pub(crate) fn set_file_op_input_for_test(&mut self, input: &str) {
        self.file_op.name = input.to_string();
    }

    pub(crate) fn file_op_name(&self) -> String {
        self.file_op.name.clone()
    }

    pub(crate) fn file_op_directory(&self) -> PathBuf {
        self.file_op.directory.clone()
    }

    pub(crate) fn apply_file_op_for_test(&mut self) {
        self.apply_file_op(false);
    }

    pub(crate) fn file_op_open(&self) -> bool {
        self.file_op.open
    }

    pub(crate) fn rename_current_for_test(&mut self) {
        self.open_file_op(FileOpKind::Rename);
    }

    pub(crate) fn duplicate_current_for_test(&mut self) {
        self.duplicate_current_file();
    }

    pub(crate) fn current_path(&self) -> Option<PathBuf> {
        self.buffer.path().map(Path::to_path_buf)
    }

    pub(crate) fn buffer_dirty(&self) -> bool {
        self.buffer.dirty()
    }

    pub(crate) fn open_file_for_test(&mut self, path: PathBuf) {
        self.open_file(path);
    }

    pub(crate) fn drop_paths_for_test(&mut self, paths: Vec<PathBuf>) {
        self.handle_drop_paths(paths);
    }

    pub(crate) fn set_drop_hover_for_test(&mut self, path: Option<PathBuf>) {
        self.drop_hover_for_test = path;
    }

    pub(crate) fn drop_hover_path_for_test(&self) -> Option<PathBuf> {
        self.drop_hover.clone()
    }
}

impl eframe::App for Glyph {
    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        // Capturing a shortcut must swallow keys before every global shortcut
        // gets a chance to run.
        self.capture_settings_key(ui);
        if self.keybindings.consume(ui, Action::Settings) {
            if self.settings_ui.open {
                self.settings_ui.open = false;
            } else {
                self.open_settings();
            }
        }
        // The terminal owns the keyboard while focused; only its toggle is
        // global. Ctrl+` remains a permanent alias.
        if self.keybindings.consume(ui, Action::Terminal)
            || ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Backtick))
        {
            self.toggle_terminal(ui.ctx());
        }
        self.handle_terminal_input(ui);
        if !self.terminal_open {
            if let Some(terminal) = self.terminal.as_mut() {
                terminal.poll();
            }
        }
        self.handle_native_drops(ui.ctx());
        let ipc_messages: Vec<IpcMessage> = self
            .ipc
            .as_ref()
            .map(|receiver| std::iter::from_fn(|| receiver.try_recv().ok()).collect())
            .unwrap_or_default();
        for message in ipc_messages {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
            if let IpcMessage::Open(Some(path)) = message {
                self.finder.open = false;
                self.palette.open = false;
                self.save_as.open = false;
                self.file_op.open = false;
                self.search.close_all();
                self.close_problems();
                self.close_lsp();
                self.terminal_focus = false;
                if path.is_dir() {
                    self.set_workspace(path);
                } else if path.is_file() {
                    self.open_global_file(path);
                }
            }
        }
        if !self.warmed_up {
            if self.warmup_at.elapsed() >= Duration::from_millis(900) {
                self.warmed_up = true;
                self.start_project_scan();
                self.start_global_index();
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
        }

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
        if self.keybindings.consume(ui, Action::Theme) {
            self.toggle_theme(ui.ctx());
        }

        // Search overlay shortcuts: consumed so the editor never sees them.
        // Specific combos first: consume_key matches modifiers logically,
        // so workspace search must be tested before find.
        if self.keybindings.consume(ui, Action::WorkspaceSearch) {
            self.finder.open = false;
            self.search.open_ws();
        }
        if self.keybindings.consume(ui, Action::Find) {
            self.finder.open = false;
            self.open_find();
        }
        if self.keybindings.consume(ui, Action::Replace) {
            self.finder.open = false;
            self.open_replace();
        }
        if self.keybindings.consume(ui, Action::Goto) {
            self.finder.open = false;
            self.search.open_goto();
        }
        // Language help is strictly on demand: no server starts until one of
        // these commands is used. Shift+F12 must be checked before F12.
        if !self.any_overlay_open() && !self.terminal_focus {
            if self.keybindings.consume(ui, Action::References) {
                self.start_lsp_request(RequestKind::References);
            } else if self.keybindings.consume(ui, Action::Definition) {
                self.start_lsp_request(RequestKind::Definition);
            }
            if self.keybindings.consume(ui, Action::Hover) {
                self.start_lsp_request(RequestKind::Hover);
            }
            if self.keybindings.consume(ui, Action::Completion) {
                self.start_lsp_request(RequestKind::Completion);
            }
        }
        // Ctrl+O is the workspace picker; Ctrl+P searches the project's files.
        // Ctrl+Shift+O stays as an alias for the picker.
        if self.keybindings.consume(ui, Action::Check) {
            self.check_current_file();
        }
        if self.keybindings.consume(ui, Action::OpenAnywhere)
            || ui.input_mut(|i| {
                i.consume_key(
                    Modifiers {
                        ctrl: true,
                        shift: true,
                        ..Modifiers::NONE
                    },
                    Key::O,
                )
            })
        {
            self.open_finder(FinderMode::Global);
        }
        // App-level shortcuts (the editor ignores them via the ctrl guard).
        if !self.any_overlay_open() && self.keybindings.consume(ui, Action::WordWrap) {
            self.toggle_word_wrap();
        }
        if self.keybindings.consume(ui, Action::SaveAs) {
            self.open_save_as();
        } else if self.keybindings.consume(ui, Action::Save) {
            self.flush_save();
        }
        if !self.any_overlay_open() {
            if self.keybindings.consume(ui, Action::NewFolder) {
                self.open_file_op(FileOpKind::NewFolder);
            } else if self.keybindings.consume(ui, Action::NewFile) {
                self.open_file_op(FileOpKind::NewFile);
            }
            if self.keybindings.consume(ui, Action::Rename) {
                self.open_file_op(FileOpKind::Rename);
            }
        }
        if self.keybindings.consume(ui, Action::Quit) {
            self.quit(ui.ctx());
        }
        // Palette before project files so Ctrl+Shift+P is never swallowed by
        // the shorter Ctrl+P binding.
        if self.keybindings.consume(ui, Action::Palette) {
            self.open_palette();
        }
        if !self.search.any_open()
            && !self.palette.open
            && !self.save_as.open
            && !ui.input(|i| i.modifiers.shift)
            && self.keybindings.consume(ui, Action::ProjectFiles)
        {
            self.open_finder(FinderMode::Files);
        }
        if self.keybindings.consume(ui, Action::Recent) {
            self.open_finder(FinderMode::Recent);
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

        self.workspace_watcher.poll();
        if self.workspace_watcher.take_due() {
            self.refresh_workspace(true);
        }

        if let Some(result) = self.workspace_worker.poll() {
            match result {
                Ok(index) => {
                    let auto_path = if self.pending_auto_open {
                        first_workspace_file(&index)
                    } else {
                        None
                    };
                    self.pending_auto_open = false;
                    self.workspace_root = Some(index.root().to_path_buf());
                    let mut index = index;
                    // The file that was opened while the scan ran must be in
                    // the list too.
                    if let Some(path) = self.buffer.path() {
                        if path.starts_with(index.root()) {
                            index.add_file(path);
                        }
                    }
                    // Every allowed workspace file is globally searchable.
                    for file in index.files() {
                        self.global_index.ensure_file(&file.path);
                    }
                    self.workspace = Some(index);
                    self.workspace_error = None;
                    // Fresh index - any cached file results are stale.
                    self.finder_cache = None;
                    self.palette_cache = None;
                    if let Some(path) = auto_path {
                        self.open_file(path);
                    }
                }
                Err(error) => {
                    self.pending_auto_open = false;
                    self.workspace_error = Some(error);
                }
            }
        }
        if let Some(projects) = self.project_worker.poll() {
            self.projects = projects;
            persist_projects_in(self.settings_dir.as_deref(), &self.projects);
            self.finder_cache = None;
        }
        while let Some(event) = self.index_worker.poll() {
            match event {
                IndexEvent::Replaced(index) => {
                    self.global_index = index;
                    self.index_checked_at = Some(Instant::now());
                    self.finder_cache = None;
                }
                IndexEvent::Batch(files) => {
                    self.global_index.extend(files);
                    self.finder_cache = None;
                }
                IndexEvent::Dirs(dirs) => {
                    self.global_index.extend_dirs(dirs);
                    self.finder_cache = None;
                }
                IndexEvent::Progress { .. } => {
                    self.finder_cache = None;
                }
                IndexEvent::Done { .. } => {
                    self.index_checked_at = Some(Instant::now());
                }
            }
        }

        while let Some(outcome) = self.check_worker.poll() {
            if outcome.seq != self.check_seq {
                continue;
            }
            self.problems.checking = false;
            self.problems.diagnostics = outcome.diagnostics;
            self.problems.tool = outcome.tool;
            self.problems.note = outcome.note;
            self.problems.selected = 0;
        }
        self.poll_lsp();
        self.lsp.shutdown_idle(LSP_IDLE);

        self.update_finder(ui);
        self.update_problems(ui);
        self.update_lsp(ui);
        self.update_external_conflict(ui);
        self.update_settings(ui);
        self.update_file_op(ui);
        self.update_save_as(ui);

        // Borderless window: a whisper-thin strip at the top drags it.
        self.drag_strip(ui);
        self.terminal_panel(ui);
        let overlay_open = self.any_overlay_open();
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

        if interaction.clicked && self.terminal_open {
            self.terminal_focus = false;
        }

        if !interaction.edits.is_empty() {
            self.last_edit = Some(Instant::now());
            self.dirty_at = Some(Instant::now());
            self.save_seq += 1;
            self.highlight.invalidate();
            self.find_cache = None; // the text changed; matches move
                                    // A check result for the old text is meaningless now.
            if self.problems.open || self.problems.checking {
                self.close_problems();
            }
        }

        // Leaving the window saves immediately — alt-tab right after typing
        // must not leave the last sentence in memory.
        let focused = ui.input(|i| i.focused);
        if focused && !self.was_focused {
            self.check_disk_change();
            self.last_disk_check = Instant::now();
        } else if focused && self.last_disk_check.elapsed() >= Duration::from_secs(1) {
            self.last_disk_check = Instant::now();
            self.check_disk_change();
        }
        if !focused && self.was_focused {
            self.flush_save();
        }
        self.was_focused = focused;

        // Autosave: half a second after typing pauses, hand the worker a rope
        // snapshot. Writes never block a frame.
        if self.buffer.dirty() {
            self.dirty_at.get_or_insert_with(Instant::now);
            if self
                .dirty_at
                .is_some_and(|t| t.elapsed() >= AUTOSAVE_DEBOUNCE)
            {
                self.dirty_at = None;
                self.autosave();
            }
        } else {
            self.dirty_at = None;
        }
        for (rev, path, result) in self.save_worker.poll() {
            if rev == self.save_seq {
                self.save_pending = false;
            }
            match result {
                Ok(())
                    if rev == self.save_seq
                        && self.buffer.revision() == self.save_rev
                        && self.buffer.path() == Some(path.as_path()) =>
                {
                    self.buffer.set_clean();
                    self.disk_stamp = disk_stamp_of(&path);
                    save_session(self);
                }
                Ok(()) => {}
                Err(e) => {
                    self.error = Some(format!("couldn't save {}: {e}", clean_path_display(&path)));
                }
            }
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

        self.show_search_overlays(ui.ctx());
        self.show_palette(ui.ctx());
        self.show_finder(ui.ctx());
        self.show_problems(ui.ctx());
        self.show_lsp(ui.ctx());
        self.show_external_conflict(ui.ctx());
        self.show_settings(ui.ctx());
        self.show_file_op(ui.ctx());
        self.show_save_as(ui.ctx());
        self.show_drop_overlay(ui.ctx());
        self.window_edge_resize(ui.ctx());

        // Alt+F4 / taskbar close: never lose the last keystrokes, and never
        // silently overwrite a file another process changed.
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            if self.buffer.dirty() {
                self.flush_save();
                if self.buffer.dirty() {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
            }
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

fn disk_stamp_of(path: &Path) -> Option<DiskStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(DiskStamp {
        modified: metadata.modified().ok(),
        len: metadata.len(),
    })
}

fn lsp_location_label(location: &LspLocation) -> String {
    let name = location
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| location.path.display().to_string());
    format!(
        "{name}:{}:{}",
        location.start.line + 1,
        location.start.character + 1
    )
}

fn lsp_visible_indices(items: &[LspListItem], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..items.len()).collect();
    }
    let mut visible: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            item.label.to_lowercase().contains(&query)
                || item
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.to_lowercase().contains(&query))
        })
        .map(|(index, _)| index)
        .collect();
    visible.sort_by_key(|index| {
        let label = items[*index].label.to_lowercase();
        (!label.starts_with(&query), label.len(), *index)
    });
    visible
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
        project_roots: app.project_roots_setting.clone(),
        check_commands: app.check_commands.clone(),
        terminal_shell: app.terminal_shell.clone(),
        terminal_height: app.terminal_height,
        word_wrap: app.word_wrap_setting,
        auto_close_tags: app.auto_close_tags,
        auto_pairs: app.auto_pairs,
        keybindings: app.keybindings.to_settings(),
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

fn load_projects_in(settings_dir: Option<&Path>) -> Vec<PathBuf> {
    let Some(root) = config_root(settings_dir) else {
        return Vec::new();
    };
    let Ok(bytes) = std::fs::read(root.join("projects.json")) else {
        return Vec::new();
    };
    let paths: Vec<String> = serde_json::from_slice(&bytes).unwrap_or_default();
    paths.into_iter().map(PathBuf::from).collect()
}

fn persist_projects_in(settings_dir: Option<&Path>, projects: &[PathBuf]) {
    let Some(root) = config_root(settings_dir) else {
        return;
    };
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    let paths: Vec<String> = projects
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&paths) {
        let _ = fs::save_atomic(&root.join("projects.json"), &json);
    }
}

fn load_workspaces_in(settings_dir: Option<&Path>) -> Vec<PathBuf> {
    let Some(root) = config_root(settings_dir) else {
        return Vec::new();
    };
    let Ok(bytes) = std::fs::read(root.join("workspaces.json")) else {
        return Vec::new();
    };
    let paths: Vec<String> = serde_json::from_slice(&bytes).unwrap_or_default();
    paths.into_iter().map(PathBuf::from).collect()
}

fn persist_workspaces_in(settings_dir: Option<&Path>, workspaces: &[PathBuf]) {
    let Some(root) = config_root(settings_dir) else {
        return;
    };
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    let paths: Vec<String> = workspaces
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&paths) {
        let _ = fs::save_atomic(&root.join("workspaces.json"), &json);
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

#[cfg(test)]
mod same_tree_tests {
    use super::same_tree;
    use std::path::Path;

    #[test]
    fn matching_is_component_wise_not_textual() {
        assert!(same_tree(
            Path::new("/work/project"),
            Path::new("/work/project/src/main.py")
        ));
        assert!(!same_tree(
            Path::new("/work/project"),
            Path::new("/work/projector/main.py")
        ));
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_and_plain_forms_are_the_same_tree() {
        assert!(same_tree(
            Path::new(r"\\?\C:\work\project"),
            Path::new(r"C:\work\project\src\main.py")
        ));
        assert!(same_tree(
            Path::new(r"c:\WORK\project"),
            Path::new(r"\\?\C:\work\Project\src\main.py")
        ));
    }
}
