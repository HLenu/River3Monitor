use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, RichText, Shadow,
    Stroke, TextStyle,
};

pub const CARD_RADIUS: u8 = 10;
pub const CARD_PADDING: i8 = 16;
pub const BENTO_GAP: f32 = 12.0;
pub const CANVAS_PADDING: i8 = 16;
pub const TOPBAR_HEIGHT: f32 = 48.0;

pub const FONT_HEADING: &str = "heading";
pub const FONT_KPI_NUM: &str = "kpi_num";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeMode {
    Auto,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn parse(value: &str) -> Self {
        match value {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::Auto,
        }
    }

    pub fn is_dark(self, ctx: &egui::Context) -> bool {
        match self {
            Self::Auto => ctx.system_theme() != Some(egui::Theme::Light),
            Self::Dark => true,
            Self::Light => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub bg_canvas: Color32,
    pub bg_surface: Color32,
    pub bg_elevated: Color32,
    pub bg_hover: Color32,
    pub border_hairline: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent_ok: Color32,
    pub accent_output: Color32,
    pub accent_warn: Color32,
    pub accent_danger: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

impl ThemePalette {
    pub const DARK: Self = Self {
        is_dark: true,
        bg_canvas: rgb(0x08090B),
        bg_surface: rgb(0x111317),
        bg_elevated: rgb(0x1A1D24),
        bg_hover: rgb(0x232732),
        border_hairline: rgb(0x22262E),
        text_primary: rgb(0xFAFAFA),
        text_secondary: rgb(0xA1A1AA),
        text_muted: rgb(0x52525B),
        accent_ok: rgb(0x10B981),
        accent_output: rgb(0x38BDF8),
        accent_warn: rgb(0xF59E0B),
        accent_danger: rgb(0xEF4444),
    };

    pub const LIGHT: Self = Self {
        is_dark: false,
        bg_canvas: rgb(0xF2F4F7),
        bg_surface: rgb(0xFFFFFF),
        bg_elevated: rgb(0xE5E7EB),
        bg_hover: rgb(0xDCE1E8),
        border_hairline: rgb(0xE2E8F0),
        text_primary: rgb(0x0F172A),
        text_secondary: rgb(0x475569),
        text_muted: rgb(0x94A3B8),
        accent_ok: rgb(0x059669),
        accent_output: rgb(0x0284C7),
        accent_warn: rgb(0xD97706),
        accent_danger: rgb(0xDC2626),
    };

    pub fn for_mode(dark: bool) -> &'static Self {
        if dark {
            &Self::DARK
        } else {
            &Self::LIGHT
        }
    }

    /// True linear-in-sRGB premultiplied alpha so `alpha = 0.12` renders at genuine 12% opacity
    /// in egui_glow without sRGB gamma lift / neon bloom.
    pub fn with_alpha(color: Color32, alpha: f32) -> Color32 {
        let a = alpha.clamp(0.0, 1.0);
        let scale = |c: u8| (f32::from(c) * a).round().clamp(0.0, 255.0) as u8;
        Color32::from_rgba_premultiplied(
            scale(color.r()),
            scale(color.g()),
            scale(color.b()),
            (255.0 * a).round().clamp(0.0, 255.0) as u8,
        )
    }

    pub fn blend(base: Color32, tint: Color32, t: f32) -> Color32 {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| -> u8 {
            (f32::from(a) * (1.0 - t) + f32::from(b) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Color32::from_rgb(
            mix(base.r(), tint.r()),
            mix(base.g(), tint.g()),
            mix(base.b(), tint.b()),
        )
    }

    /// Semantic pill background: exact 15% blend on dark surface; calm pale semantic tint on light.
    pub fn pill_bg(&self, accent: Color32) -> Color32 {
        if self.is_dark {
            Self::blend(self.bg_surface, accent, 0.15)
        } else if accent == self.accent_ok {
            rgb(0xECFDF5)
        } else if accent == self.accent_danger {
            rgb(0xFEF2F2)
        } else if accent == self.accent_warn {
            rgb(0xFFFBEB)
        } else if accent == self.accent_output {
            rgb(0xF0F9FF)
        } else {
            rgb(0xF1F5F9)
        }
    }

    /// Semantic hairline stroke for pill badges.
    pub fn pill_border(&self, accent: Color32) -> Color32 {
        if self.is_dark {
            Self::blend(self.bg_surface, accent, 0.40)
        } else if accent == self.accent_ok {
            rgb(0xA7F3D0)
        } else if accent == self.accent_danger {
            rgb(0xFECACA)
        } else if accent == self.accent_warn {
            rgb(0xFDE68A)
        } else if accent == self.accent_output {
            rgb(0xBAE6FD)
        } else {
            rgb(0xCBD5E1)
        }
    }

    /// Readable semantic text inside pill badges.
    pub fn pill_fg(&self, accent: Color32) -> Color32 {
        if self.is_dark {
            Self::blend(accent, Color32::WHITE, 0.22)
        } else if accent == self.accent_ok {
            rgb(0x047857)
        } else if accent == self.accent_danger {
            rgb(0xB91C1C)
        } else if accent == self.accent_warn {
            rgb(0xB45309)
        } else if accent == self.accent_output {
            rgb(0x0369A1)
        } else {
            self.text_secondary
        }
    }

    /// Subtle gridline for oscilloscopes and charts.
    pub fn gridline(&self) -> Color32 {
        if self.is_dark {
            Self::with_alpha(self.border_hairline, 0.72)
        } else {
            rgb(0xE5E7EB)
        }
    }

    /// Horizontal 0 W reference axis line for the mirrored oscilloscope.
    pub fn zero_axis(&self) -> Color32 {
        if self.is_dark {
            Self::with_alpha(self.text_muted, 0.50)
        } else {
            rgb(0xCBD5E1)
        }
    }

    /// Recessed container fill for top-bar nav capsule & segmented controls.
    pub fn recessed_track(&self) -> Color32 {
        if self.is_dark {
            rgb(0x0D0F13)
        } else {
            self.bg_elevated
        }
    }

    /// Active segment fill inside recessed navigation / segmented capsules.
    pub fn nav_active_bg(&self) -> Color32 {
        if self.is_dark {
            self.bg_elevated
        } else {
            self.bg_surface
        }
    }

    /// Active segment hairline border inside recessed capsules.
    pub fn nav_active_border(&self) -> Color32 {
        if self.is_dark {
            self.border_hairline
        } else {
            rgb(0xCBD5E1)
        }
    }

    /// Subtle semantic tint for outage / danger event rows.
    pub fn danger_row_bg(&self) -> Color32 {
        if self.is_dark {
            Self::blend(self.bg_surface, self.accent_danger, 0.10)
        } else {
            rgb(0xFEF2F2)
        }
    }

    /// Shutdown alert banner background.
    pub fn alert_bg(&self) -> Color32 {
        Self::blend(
            self.bg_surface,
            self.accent_danger,
            if self.is_dark { 0.14 } else { 0.07 },
        )
    }

    /// Shutdown alert banner stroke.
    pub fn alert_border(&self) -> Color32 {
        Self::with_alpha(self.accent_danger, if self.is_dark { 0.55 } else { 0.45 })
    }

    pub fn alert_title(&self) -> Color32 {
        if self.is_dark {
            rgb(0xFEE2E2)
        } else {
            rgb(0x991B1B)
        }
    }

    pub fn alert_sub(&self) -> Color32 {
        if self.is_dark {
            rgb(0xFCA5A5)
        } else {
            rgb(0x7F1D1D)
        }
    }

    /// Readable semantic foreground for numbers & captions on `bg_surface` (high contrast in light mode).
    pub fn semantic_text(&self, accent: Color32) -> Color32 {
        if self.is_dark {
            accent
        } else {
            Self::blend(accent, Color32::BLACK, 0.34)
        }
    }

    pub fn alert_btn_bg(&self) -> Color32 {
        rgb(0xB91C1C)
    }

    pub fn alert_btn_fg(&self) -> Color32 {
        Color32::WHITE
    }
}

pub fn heading_family() -> FontFamily {
    FontFamily::Name(FONT_HEADING.into())
}

pub fn kpi_family() -> FontFamily {
    FontFamily::Name(FONT_KPI_NUM.into())
}

pub fn heading_font(size: f32) -> FontId {
    FontId::new(size, heading_family())
}

pub fn kpi_font(size: f32) -> FontId {
    FontId::new(size, kpi_family())
}

pub fn mono_font(size: f32) -> FontId {
    FontId::monospace(size)
}

pub fn body_font(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn heading_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(heading_font(size)).color(color)
}

pub fn kpi_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(kpi_font(size)).color(color)
}

pub fn mono_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(mono_font(size)).color(color)
}

pub fn body_text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(body_font(size)).color(color)
}

pub fn apply_theme(ctx: &egui::Context, palette: &ThemePalette) {
    let mut visuals = if palette.is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.override_text_color = None;
    visuals.panel_fill = palette.bg_canvas;
    visuals.window_fill = palette.bg_surface;
    visuals.window_stroke = Stroke::new(1.0_f32, palette.border_hairline);
    visuals.window_corner_radius = CornerRadius::same(CARD_RADIUS);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.extreme_bg_color = palette.bg_canvas;
    visuals.faint_bg_color = palette.bg_elevated;
    visuals.code_bg_color = palette.bg_elevated;
    visuals.hyperlink_color = palette.accent_output;
    visuals.warn_fg_color = palette.accent_warn;
    visuals.error_fg_color = palette.accent_danger;

    // Eliminate egui's default blue-purple selection highlight completely.
    visuals.selection.bg_fill = palette.bg_elevated;
    visuals.selection.stroke = Stroke::new(1.0_f32, palette.border_hairline);
    visuals.text_cursor.stroke = Stroke::new(1.5_f32, palette.accent_output);
    visuals.striped = false;

    let shadow_alpha = if palette.is_dark { 110 } else { 28 };
    let popup_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(shadow_alpha),
    };
    visuals.window_shadow = popup_shadow;
    visuals.popup_shadow = popup_shadow;

    for (widget, fill, stroke_color, text_color, radius) in [
        (
            &mut visuals.widgets.noninteractive,
            palette.bg_surface,
            palette.border_hairline,
            palette.text_primary,
            6u8,
        ),
        (
            &mut visuals.widgets.inactive,
            palette.bg_elevated,
            palette.border_hairline,
            palette.text_primary,
            7u8,
        ),
        (
            &mut visuals.widgets.hovered,
            palette.bg_hover,
            palette.text_muted,
            palette.text_primary,
            7u8,
        ),
        (
            &mut visuals.widgets.active,
            palette.bg_hover,
            palette.text_secondary,
            palette.text_primary,
            7u8,
        ),
        (
            &mut visuals.widgets.open,
            palette.bg_elevated,
            palette.text_muted,
            palette.text_primary,
            7u8,
        ),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0_f32, stroke_color);
        widget.fg_stroke = Stroke::new(1.0_f32, text_color);
        widget.corner_radius = CornerRadius::same(radius);
        widget.expansion = 0.0;
    }

    let mut style = egui::Style {
        visuals,
        animation_time: 0.08,
        spacing: egui::style::Spacing {
            item_spacing: egui::vec2(8.0, 8.0),
            button_padding: egui::vec2(10.0, 5.0),
            interact_size: egui::vec2(36.0, 28.0),
            combo_width: 170.0,
            ..Default::default()
        },
        ..Default::default()
    };

    style
        .text_styles
        .insert(TextStyle::Heading, heading_font(20.0));
    style.text_styles.insert(TextStyle::Body, body_font(13.5));
    style.text_styles.insert(TextStyle::Button, body_font(13.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, mono_font(12.5));
    style.text_styles.insert(TextStyle::Small, body_font(11.5));

    let theme = if palette.is_dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);
    ctx.set_style(style);
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    fonts.font_data.insert(
        "misans_regular".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/MiSans-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "misans_medium".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/MiSans-Medium.ttf"
        ))),
    );
    fonts.font_data.insert(
        "geist_mono_regular".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/GeistMono-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "geist_mono_semibold".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/GeistMono-SemiBold.ttf"
        ))),
    );

    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.insert(0, "geist_mono_regular".into());
    proportional.insert(0, "misans_regular".into());

    let monospace = fonts.families.entry(FontFamily::Monospace).or_default();
    monospace.insert(0, "misans_regular".into());
    monospace.insert(0, "geist_mono_regular".into());

    fonts.families.insert(
        heading_family(),
        vec![
            "misans_medium".into(),
            "geist_mono_semibold".into(),
            "misans_regular".into(),
        ],
    );

    fonts.families.insert(
        kpi_family(),
        vec![
            "geist_mono_semibold".into(),
            "misans_medium".into(),
            "geist_mono_regular".into(),
            "misans_regular".into(),
        ],
    );

    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_and_light_tokens_match_spec() {
        assert_eq!(
            ThemePalette::DARK.bg_canvas,
            Color32::from_rgb(0x08, 0x09, 0x0B)
        );
        assert_eq!(
            ThemePalette::DARK.bg_surface,
            Color32::from_rgb(0x11, 0x13, 0x17)
        );
        assert_eq!(
            ThemePalette::DARK.bg_elevated,
            Color32::from_rgb(0x1A, 0x1D, 0x24)
        );
        assert_eq!(
            ThemePalette::DARK.border_hairline,
            Color32::from_rgb(0x22, 0x26, 0x2E)
        );
        assert_eq!(
            ThemePalette::DARK.text_primary,
            Color32::from_rgb(0xFA, 0xFA, 0xFA)
        );
        assert_eq!(
            ThemePalette::DARK.text_secondary,
            Color32::from_rgb(0xA1, 0xA1, 0xAA)
        );
        assert_eq!(
            ThemePalette::DARK.text_muted,
            Color32::from_rgb(0x52, 0x52, 0x5B)
        );
        assert_eq!(
            ThemePalette::DARK.accent_ok,
            Color32::from_rgb(0x10, 0xB9, 0x81)
        );
        assert_eq!(
            ThemePalette::DARK.accent_warn,
            Color32::from_rgb(0xF5, 0x9E, 0x0B)
        );
        assert_eq!(
            ThemePalette::DARK.accent_danger,
            Color32::from_rgb(0xEF, 0x44, 0x44)
        );

        assert_eq!(
            ThemePalette::LIGHT.bg_canvas,
            Color32::from_rgb(0xF2, 0xF4, 0xF7)
        );
        assert_eq!(
            ThemePalette::LIGHT.bg_surface,
            Color32::from_rgb(0xFF, 0xFF, 0xFF)
        );
        assert_eq!(
            ThemePalette::LIGHT.bg_elevated,
            Color32::from_rgb(0xE5, 0xE7, 0xEB)
        );
        assert_eq!(
            ThemePalette::LIGHT.border_hairline,
            Color32::from_rgb(0xE2, 0xE8, 0xF0)
        );
        assert_eq!(
            ThemePalette::LIGHT.text_primary,
            Color32::from_rgb(0x0F, 0x17, 0x2A)
        );
        assert_eq!(
            ThemePalette::LIGHT.text_secondary,
            Color32::from_rgb(0x47, 0x55, 0x69)
        );
        assert_eq!(
            ThemePalette::LIGHT.text_muted,
            Color32::from_rgb(0x94, 0xA3, 0xB8)
        );
        assert_eq!(
            ThemePalette::LIGHT.accent_ok,
            Color32::from_rgb(0x05, 0x96, 0x69)
        );
        assert_eq!(
            ThemePalette::LIGHT.accent_output,
            Color32::from_rgb(0x02, 0x84, 0xC7)
        );
        assert_eq!(
            ThemePalette::LIGHT.accent_warn,
            Color32::from_rgb(0xD9, 0x77, 0x06)
        );
        assert_eq!(
            ThemePalette::LIGHT.accent_danger,
            Color32::from_rgb(0xDC, 0x26, 0x26)
        );
        assert_eq!(
            ThemePalette::LIGHT.danger_row_bg(),
            Color32::from_rgb(0xFE, 0xF2, 0xF2)
        );
        assert_eq!(
            ThemePalette::LIGHT.pill_bg(ThemePalette::LIGHT.accent_ok),
            Color32::from_rgb(0xEC, 0xFD, 0xF5)
        );
    }

    #[test]
    fn embedded_fonts_have_valid_sfnt_headers() {
        for bytes in [
            include_bytes!("../assets/fonts/MiSans-Regular.ttf").as_slice(),
            include_bytes!("../assets/fonts/MiSans-Medium.ttf").as_slice(),
            include_bytes!("../assets/fonts/GeistMono-Regular.ttf").as_slice(),
            include_bytes!("../assets/fonts/GeistMono-SemiBold.ttf").as_slice(),
        ] {
            assert!(bytes.len() > 1024);
            assert!(
                bytes.starts_with(b"\0\x01\0\0") || bytes.starts_with(b"OTTO"),
                "unexpected font header"
            );
        }
    }
}
