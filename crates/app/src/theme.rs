//! Themes: one place for every design decision. All dark, all calm —
//! Everforest (the logo's palette), Nord, Dracula, Monokai Pro, Gruvbox,
//! Tokyo Night, Catppuccin Mocha and Rosé Pine.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontId, TextStyle, Visuals};
use glyph_core::highlight::Style;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeName {
    Everforest,
    Nord,
    Dracula,
    MonokaiPro,
    Gruvbox,
    TokyoNight,
    CatppuccinMocha,
    RosePine,
    Vitesse,
    DuoToneSea,
}

impl ThemeName {
    pub const ALL: [ThemeName; 10] = [
        ThemeName::Everforest,
        ThemeName::Nord,
        ThemeName::Dracula,
        ThemeName::MonokaiPro,
        ThemeName::Gruvbox,
        ThemeName::TokyoNight,
        ThemeName::CatppuccinMocha,
        ThemeName::RosePine,
        ThemeName::Vitesse,
        ThemeName::DuoToneSea,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ThemeName::Everforest => "everforest",
            ThemeName::Nord => "nord",
            ThemeName::Dracula => "dracula",
            ThemeName::MonokaiPro => "monokai",
            ThemeName::Gruvbox => "gruvbox",
            ThemeName::TokyoNight => "tokyo-night",
            ThemeName::CatppuccinMocha => "catppuccin",
            ThemeName::RosePine => "rose-pine",
            ThemeName::Vitesse => "vitesse",
            ThemeName::DuoToneSea => "duotone-sea",
        }
    }

    /// Human name for the status strip / palette.
    pub fn label(self) -> &'static str {
        match self {
            ThemeName::Everforest => "Everforest",
            ThemeName::Nord => "Nord",
            ThemeName::Dracula => "Dracula",
            ThemeName::MonokaiPro => "Monokai Pro",
            ThemeName::Gruvbox => "Gruvbox",
            ThemeName::TokyoNight => "Tokyo Night",
            ThemeName::CatppuccinMocha => "Catppuccin Mocha",
            ThemeName::RosePine => "Rosé Pine",
            ThemeName::Vitesse => "Vitesse",
            ThemeName::DuoToneSea => "DuoTone Dark · Sea",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        // "dark" was the pre-theme-store name and means our old Nord look.
        match s {
            "everforest" => Some(ThemeName::Everforest),
            "nord" | "dark" => Some(ThemeName::Nord),
            "dracula" => Some(ThemeName::Dracula),
            "monokai" => Some(ThemeName::MonokaiPro),
            "gruvbox" => Some(ThemeName::Gruvbox),
            "tokyo-night" => Some(ThemeName::TokyoNight),
            "catppuccin" => Some(ThemeName::CatppuccinMocha),
            "rose-pine" => Some(ThemeName::RosePine),
            "vitesse" => Some(ThemeName::Vitesse),
            "duotone" | "duotone-sea" => Some(ThemeName::DuoToneSea),
            _ => None,
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|t| *t == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    fn palette(self) -> Palette {
        match self {
            ThemeName::Everforest => Palette {
                bg: rgb(0x2D353B),
                fg: rgb(0xD3C6AA),
                muted: rgb(0x859289),
                hairline: rgb(0x3D484D),
                accent: rgb(0xA7C080),
                keyword: rgb(0xE67E80),
                string: rgb(0xA7C080),
                comment: rgb(0x859289),
                number: rgb(0xDBBC7F),
                function: rgb(0x83C092),
                kind: rgb(0xDBBC7F),
                constant: rgb(0xE69875),
                property: rgb(0xD3C6AA),
            },
            ThemeName::Nord => Palette {
                bg: rgb(0x101216),
                fg: rgb(0xC8CDD3),
                muted: rgb(0x5C6570),
                hairline: rgb(0x1D2127),
                accent: rgb(0x8FBCBB),
                keyword: rgb(0x81A1C1),
                string: rgb(0xA3BE8C),
                comment: rgb(0x5C6570),
                number: rgb(0xB48EAD),
                function: rgb(0x88C0D0),
                kind: rgb(0x8FBCBB),
                constant: rgb(0xD08770),
                property: rgb(0xD8DEE9),
            },
            ThemeName::Dracula => Palette {
                bg: rgb(0x282A36),
                fg: rgb(0xF8F8F2),
                muted: rgb(0x6272A4),
                hairline: rgb(0x44475A),
                accent: rgb(0xBD93F9),
                keyword: rgb(0xFF79C6),
                string: rgb(0xF1FA8C),
                comment: rgb(0x6272A4),
                number: rgb(0xBD93F9),
                function: rgb(0x50FA7B),
                kind: rgb(0x8BE9FD),
                constant: rgb(0xBD93F9),
                property: rgb(0xF8F8F2),
            },
            ThemeName::MonokaiPro => Palette {
                bg: rgb(0x2D2A2E),
                fg: rgb(0xFCFCFA),
                muted: rgb(0x727072),
                hairline: rgb(0x403E41),
                accent: rgb(0xFFD866),
                keyword: rgb(0xFF6188),
                string: rgb(0xFFD866),
                comment: rgb(0x727072),
                number: rgb(0xAB9DF2),
                function: rgb(0xA9DC76),
                kind: rgb(0x78DCE8),
                constant: rgb(0xAB9DF2),
                property: rgb(0xFCFCFA),
            },
            ThemeName::Gruvbox => Palette {
                bg: rgb(0x282828),
                fg: rgb(0xEBDBB2),
                muted: rgb(0x928374),
                hairline: rgb(0x3C3836),
                accent: rgb(0xFABD2F),
                keyword: rgb(0xFB4934),
                string: rgb(0xB8BB26),
                comment: rgb(0x928374),
                number: rgb(0xD3869B),
                function: rgb(0xB8BB26),
                kind: rgb(0x83A598),
                constant: rgb(0xD3869B),
                property: rgb(0xEBDBB2),
            },
            ThemeName::TokyoNight => Palette {
                bg: rgb(0x1A1B26),
                fg: rgb(0xC0CAF5),
                muted: rgb(0x565F89),
                hairline: rgb(0x292E42),
                accent: rgb(0x7AA2F7),
                keyword: rgb(0xBB9AF7),
                string: rgb(0x9ECE6A),
                comment: rgb(0x565F89),
                number: rgb(0xFF9E64),
                function: rgb(0x7AA2F7),
                kind: rgb(0x2AC3DE),
                constant: rgb(0xFF9E64),
                property: rgb(0xC0CAF5),
            },
            ThemeName::CatppuccinMocha => Palette {
                bg: rgb(0x1E1E2E),
                fg: rgb(0xCDD6F4),
                muted: rgb(0x6C7086),
                hairline: rgb(0x313244),
                accent: rgb(0xCBA6F7),
                keyword: rgb(0xCBA6F7),
                string: rgb(0xA6E3A1),
                comment: rgb(0x6C7086),
                number: rgb(0xFAB387),
                function: rgb(0x89B4FA),
                kind: rgb(0x89DCEB),
                constant: rgb(0xFAB387),
                property: rgb(0xCDD6F4),
            },
            ThemeName::RosePine => Palette {
                bg: rgb(0x191724),
                fg: rgb(0xE0DEF4),
                muted: rgb(0x6E6A86),
                hairline: rgb(0x26233A),
                accent: rgb(0xC4A7E7),
                keyword: rgb(0xC4A7E7),
                string: rgb(0xF6C177),
                comment: rgb(0x6E6A86),
                number: rgb(0xEB6F92),
                function: rgb(0x9CCFD8),
                kind: rgb(0x9CCFD8),
                constant: rgb(0xEBBCBA),
                property: rgb(0xE0DEF4),
            },
            ThemeName::Vitesse => Palette {
                bg: rgb(0x121212),
                fg: rgb(0xDBD7CA),
                muted: rgb(0x758575),
                hairline: rgb(0x1F1F1F),
                accent: rgb(0x4D9375),
                keyword: rgb(0x4D9375),
                string: rgb(0xC98A7D),
                comment: rgb(0x758575),
                number: rgb(0xB8A965),
                function: rgb(0x80A665),
                kind: rgb(0x5EAAb5),
                constant: rgb(0xCB7676),
                property: rgb(0xDBD7CA),
            },
            ThemeName::DuoToneSea => Palette {
                bg: rgb(0x1B2733),
                fg: rgb(0xE4EDF5),
                muted: rgb(0x5A7A93),
                hairline: rgb(0x243444),
                accent: rgb(0x6FC7D8),
                keyword: rgb(0xF2A26D),
                string: rgb(0x8FD4C1),
                comment: rgb(0x5A7A93),
                number: rgb(0xF2A26D),
                function: rgb(0x6FC7D8),
                kind: rgb(0x8FD4C1),
                constant: rgb(0xF2A26D),
                property: rgb(0xE4EDF5),
            },
        }
    }
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// Full color record for one theme (internal to this module).
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg: Color32,
    pub fg: Color32,
    pub muted: Color32,
    pub hairline: Color32,
    /// The single accent — caret, selections, active elements.
    pub accent: Color32,
    pub keyword: Color32,
    pub string: Color32,
    pub comment: Color32,
    pub number: Color32,
    pub function: Color32,
    pub kind: Color32,
    pub constant: Color32,
    pub property: Color32,
}

/// Syntax colors, split out so callers can stay field-flat on the basics.
#[derive(Clone, Copy, Debug)]
pub struct Syntax {
    pub keyword: Color32,
    pub string: Color32,
    pub comment: Color32,
    pub number: Color32,
    pub function: Color32,
    pub kind: Color32,
    pub constant: Color32,
    pub property: Color32,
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
    pub syntax: Syntax,
    pub font_size: f32,
    pub mono_family: String,
}

impl Default for Theme {
    fn default() -> Self {
        Self::new(ThemeName::Everforest, 20.0)
    }
}

impl Theme {
    pub fn new(name: ThemeName, font_size: f32) -> Self {
        let palette = name.palette();
        Self {
            name,
            bg: palette.bg,
            fg: palette.fg,
            muted: palette.muted,
            hairline: palette.hairline,
            accent: palette.accent,
            syntax: Syntax {
                keyword: palette.keyword,
                string: palette.string,
                comment: palette.comment,
                number: palette.number,
                function: palette.function,
                kind: palette.kind,
                constant: palette.constant,
                property: palette.property,
            },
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

    /// Fonts + colors — call once at startup or after a font-size change.
    pub fn install(&self, ctx: &egui::Context) {
        self.install_fonts(ctx);
        self.install_colors(ctx);
    }

    /// Fonts only. Re-running set_fonts on a live context rebuilds the
    /// glyph atlas, which invalidates every laid-out galley; we never
    /// change families mid-session, so this runs only when the size does.
    pub fn install_fonts(&self, ctx: &egui::Context) {
        let mut fonts = FontDefinitions::default();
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
        let egui_theme = egui::Theme::Dark;

        let mut style = (*ctx.style_of(egui_theme)).clone();
        style.text_styles = [
            (TextStyle::Monospace, FontId::monospace(self.font_size)),
            (TextStyle::Body, FontId::monospace(self.font_size)),
            (TextStyle::Button, FontId::monospace(self.font_size)),
            (TextStyle::Small, FontId::monospace(12.0)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        ctx.set_style_of(egui_theme, style);

        let mut visuals = Visuals::dark();
        visuals.panel_fill = self.bg;
        visuals.window_fill = self.bg;
        visuals.extreme_bg_color = self.bg;
        visuals.faint_bg_color = self.hairline;
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, self.hairline);
        visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, self.fg);

        // Selection and buttons follow the calm accent instead of egui's
        // default blue — the single biggest "generic IDE" tell.
        let accent_soft =
            Color32::from_rgba_unmultiplied(self.accent.r(), self.accent.g(), self.accent.b(), 48);
        let accent_strong =
            Color32::from_rgba_unmultiplied(self.accent.r(), self.accent.g(), self.accent.b(), 96);
        visuals.selection.bg_fill = accent_soft;
        // Text inside selected rows uses this color — keep it bright.
        visuals.selection.stroke = egui::Stroke::new(1.0, self.fg);
        visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.hovered.weak_bg_fill = accent_soft;
        visuals.widgets.active.weak_bg_fill = accent_strong;
        visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
        visuals.widgets.hovered.bg_fill = accent_soft;
        visuals.widgets.active.bg_fill = accent_strong;
        visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, self.hairline);
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, self.accent);
        visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0, self.accent);
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, self.fg);
        visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, self.fg);
        visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0, self.fg);
        ctx.set_visuals_of(egui_theme, visuals);
    }

    /// A modal frame shared by every overlay: calm hairline, soft shadow.
    pub fn modal_frame(&self) -> egui::Frame {
        egui::Frame::NONE
            .fill(self.bg)
            .stroke(egui::Stroke::new(1.0, self.hairline))
            .corner_radius(10)
            .inner_margin(egui::Margin::same(18))
            .shadow(egui::epaint::Shadow {
                offset: [0, 10],
                blur: 28,
                spread: 0,
                color: Color32::from_black_alpha(110),
            })
    }

    /// Syntax colors — a calm set per theme. Identifiers stay base fg.
    pub fn style_color(&self, style: Style) -> Color32 {
        let s = &self.syntax;
        match style {
            Style::Normal => self.fg,
            Style::Keyword => s.keyword,
            Style::Str => s.string,
            Style::Comment => s.comment,
            Style::Number => s.number,
            Style::Function => s.function,
            Style::Type => s.kind,
            Style::Constant => s.constant,
            Style::Property => s.property,
        }
    }
}

static FONT_BYTES: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();

/// The font is compiled into the binary rather than read from disk, so a
/// downloaded release looks identical to a development build no matter which
/// directory it is launched from.
fn cached_font_bytes() -> Option<&'static Vec<u8>> {
    FONT_BYTES
        .get_or_init(|| {
            let embedded: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
            if embedded.is_empty() {
                None
            } else {
                Some(embedded.to_vec())
            }
        })
        .as_ref()
}
