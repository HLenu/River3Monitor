use eframe::egui::{self, Color32, CornerRadius, Stroke};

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

#[derive(Clone, Copy)]
pub struct Palette {
    pub canvas: Color32,
    pub panel: Color32,
    pub elevated: Color32,
    pub hover: Color32,
    pub badge_bg: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub control_border: Color32,
    pub gridline: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub green: Color32,
    pub red: Color32,
    pub blue: Color32,
    pub amber: Color32,
    pub alert_bg: Color32,
    pub alert_border: Color32,
    pub alert_title: Color32,
    pub alert_sub: Color32,
    pub alert_btn_bg: Color32,
    pub alert_btn_fg: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

impl Palette {
    pub const DARK: Self = Self {
        canvas: rgb(0x09090b),
        panel: rgb(0x111113),
        elevated: rgb(0x19191d),
        hover: rgb(0x303038),
        badge_bg: rgb(0x1b1b20),
        border: rgb(0x2f2f35),
        divider: rgb(0x303037),
        control_border: rgb(0x393940),
        gridline: rgb(0x36363c),
        text_primary: rgb(0xeeeef3),
        text_secondary: rgb(0xb6b6c0),
        text_muted: rgb(0x82828e),
        green: rgb(0x53cda2),
        red: rgb(0xff91a6),
        blue: rgb(0x8baaf5),
        amber: rgb(0xe8c28c),
        alert_bg: rgb(0x231519),
        alert_border: rgb(0x824451),
        alert_title: rgb(0xffd1db),
        alert_sub: rgb(0xe6c0c9),
        alert_btn_bg: rgb(0xef8499),
        alert_btn_fg: rgb(0x210f14),
    };

    pub const LIGHT: Self = Self {
        canvas: rgb(0xf4f5f7),
        panel: rgb(0xffffff),
        elevated: rgb(0xeceef2),
        hover: rgb(0xdfe3ea),
        badge_bg: rgb(0xf7f1e3),
        border: rgb(0xd4d8e0),
        divider: rgb(0xdfe3ea),
        control_border: rgb(0xc5cbd6),
        gridline: rgb(0xe3e6ec),
        text_primary: rgb(0x12141a),
        text_secondary: rgb(0x4c5362),
        text_muted: rgb(0x747c8c),
        green: rgb(0x0f8a5f),
        red: rgb(0xc92a49),
        blue: rgb(0x1d5fd6),
        amber: rgb(0xa66a00),
        alert_bg: rgb(0xfff0f3),
        alert_border: rgb(0xe06c82),
        alert_title: rgb(0x8f132d),
        alert_sub: rgb(0x6e2232),
        alert_btn_bg: rgb(0xc92a49),
        alert_btn_fg: rgb(0xffffff),
    };
}

pub fn apply_theme(ctx: &egui::Context, palette: &Palette) {
    let dark = palette.canvas == Palette::DARK.canvas;
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.override_text_color = None;
    visuals.panel_fill = palette.canvas;
    visuals.window_fill = palette.panel;
    visuals.window_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.menu_corner_radius = CornerRadius::same(6);
    visuals.extreme_bg_color = palette.canvas;
    visuals.faint_bg_color = palette.elevated;
    visuals.code_bg_color = palette.elevated;
    visuals.hyperlink_color = palette.blue;
    visuals.warn_fg_color = palette.amber;
    visuals.error_fg_color = palette.red;
    visuals.selection.bg_fill = palette.hover;
    visuals.selection.stroke = Stroke::new(1.0_f32, palette.blue);
    for (widget, fill, text) in [
        (
            &mut visuals.widgets.noninteractive,
            palette.panel,
            palette.text_primary,
        ),
        (
            &mut visuals.widgets.inactive,
            palette.elevated,
            palette.text_primary,
        ),
        (
            &mut visuals.widgets.hovered,
            palette.hover,
            palette.text_primary,
        ),
        (
            &mut visuals.widgets.active,
            palette.hover,
            palette.text_primary,
        ),
        (
            &mut visuals.widgets.open,
            palette.elevated,
            palette.text_primary,
        ),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0_f32, palette.control_border);
        widget.fg_stroke = Stroke::new(1.0_f32, text);
        widget.corner_radius = CornerRadius::same(4);
        widget.expansion = 0.0;
    }
    let style = egui::Style {
        visuals,
        animation_time: 0.0,
        spacing: egui::style::Spacing {
            item_spacing: egui::vec2(8.0, 8.0),
            button_padding: egui::vec2(9.0, 4.0),
            interact_size: egui::vec2(40.0, 27.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let theme = if dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);
    ctx.set_style(style);
}

pub fn install_system_fonts(ctx: &egui::Context) {
    #[cfg(windows)]
    {
        use egui::{FontData, FontDefinitions, FontFamily};
        use std::{
            path::PathBuf,
            sync::{Arc, OnceLock},
        };

        static CJK_FONT: OnceLock<Option<&'static [u8]>> = OnceLock::new();

        let directory = std::env::var_os("WINDIR")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
            .join("Fonts");
        let read_font = |name: &str| {
            let bytes = std::fs::read(directory.join(name)).ok()?;
            let valid_header = bytes.starts_with(b"ttcf")
                || bytes.starts_with(b"\0\x01\0\0")
                || bytes.starts_with(b"OTTO");
            (bytes.len() >= 32 && valid_header).then_some(bytes)
        };

        let mut fonts = FontDefinitions::default();
        // Keep one process-wide buffer so epaint can parse it without copying it.
        let cjk = CJK_FONT.get_or_init(|| {
            ["msyhl.ttc", "msyh.ttc", "simhei.ttf"]
                .into_iter()
                .find_map(read_font)
                .map(|bytes| &*bytes.leak())
        });
        if let Some(bytes) = *cjk {
            fonts
                .font_data
                .insert("cjk".into(), Arc::new(FontData::from_static(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk".into());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("cjk".into());
        } else if let Some(bytes) = read_font("segoeui.ttf") {
            fonts
                .font_data
                .insert("segoeui".into(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "segoeui".into());
        }
        if let Some(bytes) = ["CascadiaMono.ttf", "consola.ttf"]
            .into_iter()
            .find_map(read_font)
        {
            fonts
                .font_data
                .insert("system_mono".into(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "system_mono".into());
        }
        ctx.set_fonts(fonts);
    }
    #[cfg(not(windows))]
    let _ = ctx;
}
