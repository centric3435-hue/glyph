//! The theme: one place for every design decision. Minimal & calm, in three
//! moods: a nord-inspired dark, a warm paper light and Everforest. All
//! colors live here.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontId, TextStyle, Visuals};
use glyph_core::highlight::Style;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeName {
    Dark,
    Light,
    Everforest,
}

impl ThemeName {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeName::Dark => "dark",
            ThemeName::Light => "light",
            ThemeName::Everforest => "everforest",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "dark" => Some(ThemeName::Dark),
            "light" => Some(ThemeName::Light),
            "everforest" => Some(ThemeName::Everforest),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Theme {
    pub name: ThemeName,
    pub bg: Color32,
    pub fg: Color32,
    pub muted: Color32,
    pub hairline: Color32,
    /// The single accent — reserved for the caret, active overlays and
    /// the dirty-dot. Everything else is grayscale + syntax colors.
    pub accent: Color32,
    pub font_size: f32,
    pub mono_family: String,
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark(14.0)
    }
}

impl Theme {
    pub fn dark(font_size: f32) -> Self {
        Self {
            name: ThemeName::Dark,
            bg: Color32::from_rgb(0x10, 0x12, 0x16),
            fg: Color32::from_rgb(0xC8, 0xCD, 0xD3),
            muted: Color32::from_rgb(0x5C, 0x65, 0x70),
            hairline: Color32::from_rgb(0x1D, 0x21, 0x27),
            accent: Color32::from_rgb(0x8F, 0xBC, 0xBB), // nord frost
            font_size,
            mono_family: "JetBrainsMono".into(),
        }
    }

    pub fn light(font_size: f32) -> Self {
        Self {
            name: ThemeName::Light,
            bg: Color32::from_rgb(0xFA, 0xF7, 0xF2), // warm paper
            fg: Color32::from_rgb(0x3B, 0x3A, 0x36), // warm charcoal
            muted: Color32::from_rgb(0x8A, 0x85, 0x7C),
            hairline: Color32::from_rgb(0xE4, 0xDF, 0xD6),
            accent: Color32::from_rgb(0x2F, 0x7E, 0x76), // deeper teal
            font_size,
            mono_family: "JetBrainsMono".into(),
        }
    }

    /// Everforest — the forest at dusk. The logo's palette.
    pub fn everforest(font_size: f32) -> Self {
        Self {
            name: ThemeName::Everforest,
            bg: Color32::from_rgb(0x2D, 0x35, 0x3B), // deep charcoal green
            fg: Color32::from_rgb(0xD3, 0xC6, 0xAA), // warm cream
            muted: Color32::from_rgb(0x85, 0x92, 0x89), // moss grey
            hairline: Color32::from_rgb(0x3D, 0x48, 0x4D),
            accent: Color32::from_rgb(0xA7, 0xC0, 0x80), // forest green
            font_size,
            mono_family: "JetBrainsMono".into(),
        }
    }

    pub fn with_font_size(&self, font_size: f32) -> Self {
        let mut theme = self.clone();
        theme.font_size = font_size.clamp(9.0, 28.0);
        theme
    }

    pub fn font_id(&self) -> FontId {
        FontId::monospace(self.font_size)
    }

    /// Install fonts and repaint all colors/spacing. Call after any theme
    /// or font-size change.
    /// Fonts + colors — call once at startup or after a font-size change.
    pub fn install(&self, ctx: &egui::Context) {
        self.install_fonts(ctx);
        self.install_colors(ctx);
    }

    /// Fonts only. Re-running set_fonts on a live context rebuilds the
    /// glyph atlas, which invalidates every laid-out galley; we never
    /// change families mid-session, so this runs only when the size does.
    pub fn install_fonts(&self, ctx: &egui::Context) {
        // --- fonts -------------------------------------------------------
        let mut fonts = FontDefinitions::default();
        // Prefer a local JetBrains Mono; fall back to egui's built-ins.
        // Try CWD-relative first (running from the repo), then the manifest
        // path (tests, or running the exe from anywhere else).
        if let Some(bytes) = cached_font_bytes() {
            fonts.font_data.insert(
                self.mono_family.clone(),
                FontData::from_owned(bytes.clone()).into(),
            );
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .insert(0, self.mono_family.clone());
            }
        }
        ctx.set_fonts(fonts);
    }

    /// Colors, text sizes and visuals — cheap, safe to re-run any time.
    pub fn install_colors(&self, ctx: &egui::Context) {
        // Everything is monospace; glyph has no proportional UI text.
        let (pref, egui_theme) = match self.name {
            ThemeName::Dark => (egui::ThemePreference::Dark, egui::Theme::Dark),
            ThemeName::Light => (egui::ThemePreference::Light, egui::Theme::Light),
            ThemeName::Everforest => (egui::ThemePreference::Dark, egui::Theme::Dark),
        };
        // NOTE: we deliberately do NOT call ctx.set_theme(ThemePreference):
        // it makes egui discard and re-run the current pass mid-frame, which
        // corrupts rendering under the test renderer. Our UI is painted
        // entirely with this struct's colors anyway.
        let _ = pref;

        let mut style = (*ctx.style_of(egui_theme)).clone();
        style.text_styles = [
            (TextStyle::Monospace, FontId::monospace(self.font_size)),
            (TextStyle::Body, FontId::monospace(self.font_size)),
            (TextStyle::Button, FontId::monospace(self.font_size)),
            (TextStyle::Small, FontId::monospace(11.0)),
        ]
        .into();
        ctx.set_style_of(egui_theme, style);

        // --- visuals -----------------------------------------------------
        let mut visuals = match self.name {
            ThemeName::Dark | ThemeName::Everforest => Visuals::dark(),
            ThemeName::Light => Visuals::light(),
        };
        visuals.panel_fill = self.bg;
        visuals.window_fill = self.bg;
        visuals.extreme_bg_color = self.bg;
        visuals.faint_bg_color = self.hairline;
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, self.hairline);
        visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, self.fg);
        ctx.set_visuals_of(egui_theme, visuals);
    }

    /// Syntax colors — a calm set per mood. Identifiers stay base fg.
    pub fn style_color(&self, style: Style) -> Color32 {
        match self.name {
            ThemeName::Dark => match style {
                Style::Normal => self.fg,
                Style::Keyword => Color32::from_rgb(0x81, 0xA1, 0xC1), // nord blue
                Style::Str => Color32::from_rgb(0xA3, 0xBE, 0x8C),     // nord green
                Style::Comment => self.muted,
                Style::Number => Color32::from_rgb(0xB4, 0x8E, 0xAD), // nord purple
                Style::Function => Color32::from_rgb(0x88, 0xC0, 0xD0), // frost cyan
                Style::Type => self.accent,                           // frost teal
                Style::Constant => Color32::from_rgb(0xD0, 0x87, 0x70), // nord orange
                Style::Property => Color32::from_rgb(0xD8, 0xDE, 0xE9), // near-white
            },
            ThemeName::Light => match style {
                Style::Normal => self.fg,
                Style::Keyword => Color32::from_rgb(0x3D, 0x6A, 0x8F), // steel blue
                Style::Str => Color32::from_rgb(0x4F, 0x7D, 0x4F),     // moss green
                Style::Comment => self.muted,
                Style::Number => Color32::from_rgb(0x8A, 0x56, 0xA5), // soft plum
                Style::Function => Color32::from_rgb(0x1F, 0x6E, 0x82), // deep teal-cyan
                Style::Type => self.accent,
                Style::Constant => Color32::from_rgb(0xB0, 0x56, 0x3A), // clay
                Style::Property => Color32::from_rgb(0x56, 0x52, 0x4B), // warm gray
            },
            ThemeName::Everforest => match style {
                Style::Normal => self.fg,
                Style::Keyword => Color32::from_rgb(0xE6, 0x7E, 0x80), // soft red
                Style::Str => Color32::from_rgb(0xA7, 0xC0, 0x80),     // forest green
                Style::Comment => self.muted,                          // moss grey
                Style::Number => Color32::from_rgb(0xDB, 0xBC, 0x7F),  // warm yellow
                Style::Function => Color32::from_rgb(0x83, 0xC0, 0x92), // aqua
                Style::Type => Color32::from_rgb(0xDB, 0xBC, 0x7F),    // yellow
                Style::Constant => Color32::from_rgb(0xE6, 0x98, 0x75), // orange
                Style::Property => self.fg,                            // warm cream
            },
        }
    }
}

static FONT_BYTES: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();

fn cached_font_bytes() -> Option<&'static Vec<u8>> {
    FONT_BYTES
        .get_or_init(|| {
            let candidates = [
                "assets/fonts/JetBrainsMono-Regular.ttf".to_string(),
                format!(
                    "{}/../../assets/fonts/JetBrainsMono-Regular.ttf",
                    env!("CARGO_MANIFEST_DIR")
                ),
            ];
            candidates.iter().find_map(|p| std::fs::read(p).ok())
        })
        .as_ref()
}
