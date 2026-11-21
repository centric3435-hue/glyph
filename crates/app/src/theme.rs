//! The theme: one place for every design decision. Minimal & calm.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontId, TextStyle, Visuals};

pub struct Theme {
    pub bg: Color32,
    pub fg: Color32,
    pub muted: Color32,
    pub hairline: Color32,
    /// The single accent — reserved for cursor + active elements only.
    pub accent: Color32,
    pub font_size: f32,
    pub mono_family: String,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            bg: Color32::from_rgb(0x10, 0x12, 0x16),
            fg: Color32::from_rgb(0xC8, 0xCD, 0xD3),
            muted: Color32::from_rgb(0x5C, 0x65, 0x70),
            hairline: Color32::from_rgb(0x1D, 0x21, 0x27),
            accent: Color32::from_rgb(0x8F, 0xBC, 0xBB), // nord frost, calm teal
            font_size: 14.0,
            mono_family: "JetBrainsMono".into(),
        }
    }
}

impl Theme {
    pub fn font_id(&self) -> FontId {
        FontId::monospace(self.font_size)
    }

    /// Install fonts and repaint all colors/spacing. Call once at startup.
    pub fn install(&self, ctx: &egui::Context) {
        // --- fonts -------------------------------------------------------
        let mut fonts = FontDefinitions::default();
        // Prefer a local JetBrains Mono; fall back to egui's built-ins.
        if let Ok(bytes) = std::fs::read("assets/fonts/JetBrainsMono-Regular.ttf") {
            fonts
                .font_data
                .insert(self.mono_family.clone(), FontData::from_owned(bytes).into());
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .insert(0, self.mono_family.clone());
            }
        }
        ctx.set_fonts(fonts);

        // Everything is monospace; hush has no proportional UI text.
        let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
        style.text_styles = [
            (TextStyle::Monospace, FontId::monospace(self.font_size)),
            (TextStyle::Body, FontId::monospace(self.font_size)),
            (TextStyle::Button, FontId::monospace(self.font_size)),
            (TextStyle::Small, FontId::monospace(11.0)),
        ]
        .into();
        ctx.set_style_of(egui::Theme::Dark, style);

        // --- visuals -----------------------------------------------------
        ctx.set_theme(egui::ThemePreference::Dark);
        let mut visuals = Visuals::dark();
        visuals.panel_fill = self.bg;
        visuals.window_fill = self.bg;
        visuals.extreme_bg_color = self.bg;
        visuals.faint_bg_color = self.hairline;
        visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, self.hairline);
        visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, self.fg);
        ctx.set_visuals_of(egui::Theme::Dark, visuals);
    }
}
