use eframe::egui::{
    self, vec2, Color32, CornerRadius, Image, ImageSource, Rect, Response, Sense, Stroke, Ui,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Settings,
    Sun,
    Moon,
    Minus,
    Square,
    Restore,
    Close,
    Plug,
    SineWave,
    Refresh,
    Download,
    Zap,
    Bell,
    Bluetooth,
    ShieldCheck,
    Terminal,
    AlertTriangle,
    ArrowDown,
    ArrowUp,
    Play,
    Stop,
    Lock,
    Plus,
    Trash,
    RotateCcw,
    Sliders,
    Activity,
}

impl Icon {
    pub fn source(self) -> ImageSource<'static> {
        match self {
            Self::Settings => ImageSource::Bytes {
                uri: "bytes://icons/settings.svg".into(),
                bytes: include_bytes!("../assets/icons/settings.svg")
                    .as_slice()
                    .into(),
            },
            Self::Sun => ImageSource::Bytes {
                uri: "bytes://icons/sun.svg".into(),
                bytes: include_bytes!("../assets/icons/sun.svg").as_slice().into(),
            },
            Self::Moon => ImageSource::Bytes {
                uri: "bytes://icons/moon.svg".into(),
                bytes: include_bytes!("../assets/icons/moon.svg").as_slice().into(),
            },
            Self::Minus => ImageSource::Bytes {
                uri: "bytes://icons/minus.svg".into(),
                bytes: include_bytes!("../assets/icons/minus.svg")
                    .as_slice()
                    .into(),
            },
            Self::Square => ImageSource::Bytes {
                uri: "bytes://icons/square.svg".into(),
                bytes: include_bytes!("../assets/icons/square.svg")
                    .as_slice()
                    .into(),
            },
            Self::Restore => ImageSource::Bytes {
                uri: "bytes://icons/restore.svg".into(),
                bytes: include_bytes!("../assets/icons/restore.svg")
                    .as_slice()
                    .into(),
            },
            Self::Close => ImageSource::Bytes {
                uri: "bytes://icons/x.svg".into(),
                bytes: include_bytes!("../assets/icons/x.svg").as_slice().into(),
            },
            Self::Plug => ImageSource::Bytes {
                uri: "bytes://icons/plug.svg".into(),
                bytes: include_bytes!("../assets/icons/plug.svg").as_slice().into(),
            },
            Self::SineWave => ImageSource::Bytes {
                uri: "bytes://icons/sine-wave.svg".into(),
                bytes: include_bytes!("../assets/icons/sine-wave.svg")
                    .as_slice()
                    .into(),
            },
            Self::Refresh => ImageSource::Bytes {
                uri: "bytes://icons/refresh-cw.svg".into(),
                bytes: include_bytes!("../assets/icons/refresh-cw.svg")
                    .as_slice()
                    .into(),
            },
            Self::Download => ImageSource::Bytes {
                uri: "bytes://icons/download.svg".into(),
                bytes: include_bytes!("../assets/icons/download.svg")
                    .as_slice()
                    .into(),
            },
            Self::Zap => ImageSource::Bytes {
                uri: "bytes://icons/zap.svg".into(),
                bytes: include_bytes!("../assets/icons/zap.svg").as_slice().into(),
            },
            Self::Bell => ImageSource::Bytes {
                uri: "bytes://icons/bell.svg".into(),
                bytes: include_bytes!("../assets/icons/bell.svg").as_slice().into(),
            },
            Self::Bluetooth => ImageSource::Bytes {
                uri: "bytes://icons/bluetooth.svg".into(),
                bytes: include_bytes!("../assets/icons/bluetooth.svg")
                    .as_slice()
                    .into(),
            },
            Self::ShieldCheck => ImageSource::Bytes {
                uri: "bytes://icons/shield-check.svg".into(),
                bytes: include_bytes!("../assets/icons/shield-check.svg")
                    .as_slice()
                    .into(),
            },
            Self::Terminal => ImageSource::Bytes {
                uri: "bytes://icons/terminal.svg".into(),
                bytes: include_bytes!("../assets/icons/terminal.svg")
                    .as_slice()
                    .into(),
            },
            Self::AlertTriangle => ImageSource::Bytes {
                uri: "bytes://icons/alert-triangle.svg".into(),
                bytes: include_bytes!("../assets/icons/alert-triangle.svg")
                    .as_slice()
                    .into(),
            },
            Self::ArrowDown => ImageSource::Bytes {
                uri: "bytes://icons/arrow-down.svg".into(),
                bytes: include_bytes!("../assets/icons/arrow-down.svg")
                    .as_slice()
                    .into(),
            },
            Self::ArrowUp => ImageSource::Bytes {
                uri: "bytes://icons/arrow-up.svg".into(),
                bytes: include_bytes!("../assets/icons/arrow-up.svg")
                    .as_slice()
                    .into(),
            },
            Self::Play => ImageSource::Bytes {
                uri: "bytes://icons/play.svg".into(),
                bytes: include_bytes!("../assets/icons/play.svg").as_slice().into(),
            },
            Self::Stop => ImageSource::Bytes {
                uri: "bytes://icons/stop.svg".into(),
                bytes: include_bytes!("../assets/icons/stop.svg").as_slice().into(),
            },
            Self::Lock => ImageSource::Bytes {
                uri: "bytes://icons/lock.svg".into(),
                bytes: include_bytes!("../assets/icons/lock.svg").as_slice().into(),
            },
            Self::Plus => ImageSource::Bytes {
                uri: "bytes://icons/plus.svg".into(),
                bytes: include_bytes!("../assets/icons/plus.svg").as_slice().into(),
            },
            Self::Trash => ImageSource::Bytes {
                uri: "bytes://icons/trash.svg".into(),
                bytes: include_bytes!("../assets/icons/trash.svg")
                    .as_slice()
                    .into(),
            },
            Self::RotateCcw => ImageSource::Bytes {
                uri: "bytes://icons/rotate-ccw.svg".into(),
                bytes: include_bytes!("../assets/icons/rotate-ccw.svg")
                    .as_slice()
                    .into(),
            },
            Self::Sliders => ImageSource::Bytes {
                uri: "bytes://icons/sliders.svg".into(),
                bytes: include_bytes!("../assets/icons/sliders.svg")
                    .as_slice()
                    .into(),
            },
            Self::Activity => ImageSource::Bytes {
                uri: "bytes://icons/activity.svg".into(),
                bytes: include_bytes!("../assets/icons/activity.svg")
                    .as_slice()
                    .into(),
            },
        }
    }
}

pub fn install(ctx: &egui::Context) {
    egui_extras::install_image_loaders(ctx);
}

pub fn image(icon: Icon, size: f32, tint: Color32) -> Image<'static> {
    Image::new(icon.source())
        .fit_to_exact_size(vec2(size, size))
        .tint(tint)
}

pub fn icon_16(icon: Icon, tint: Color32) -> Image<'static> {
    image(icon, 16.0, tint)
}

pub fn paint_at(ui: &Ui, icon: Icon, rect: Rect, tint: Color32) {
    Image::new(icon.source())
        .fit_to_exact_size(rect.size())
        .tint(tint)
        .paint_at(ui, rect);
}

/// Renders a crisp borderless (or subtle active-fill) square icon button for toolbars & titlebar.
#[allow(clippy::too_many_arguments)]
pub fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    icon_size: f32,
    button_size: f32,
    tint: Color32,
    active: bool,
    active_bg: Color32,
    hover_bg: Color32,
    hover_tint: Color32,
    border: Option<Color32>,
    tooltip: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(button_size, button_size), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let bg = if hovered {
            hover_bg
        } else if active {
            active_bg
        } else {
            Color32::TRANSPARENT
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
        }
        if let Some(stroke_color) = border.filter(|_| active || hovered) {
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(6),
                Stroke::new(1.0_f32, stroke_color),
                egui::StrokeKind::Inside,
            );
        }
        let icon_rect = Rect::from_center_size(rect.center(), vec2(icon_size, icon_size));
        let fg = if hovered || active { hover_tint } else { tint };
        paint_at(ui, icon, icon_rect, fg);
    }
    response.on_hover_text(tooltip)
}

/// Renders a styled button with a leading 16px Lucide SVG icon and label text.
pub fn labeled_button(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    tint: Color32,
    fill: Color32,
    border: Color32,
) -> Response {
    let button = egui::Button::image_and_text(
        icon_16(icon, tint),
        egui::RichText::new(label).color(tint).size(13.0),
    )
    .fill(fill)
    .stroke(Stroke::new(1.0_f32, border))
    .corner_radius(CornerRadius::same(7))
    .min_size(vec2(0.0, 30.0));
    ui.add(button)
}
