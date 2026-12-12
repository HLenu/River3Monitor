pub mod dashboard;
pub mod history;
pub mod notify;
pub mod power;
pub mod settings;

use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, DragValue, Layout, Margin, Sense, Stroke,
    StrokeKind, TextEdit, Ui,
};

use crate::{
    icons::{self, icon_16, Icon},
    theme::{body_font, body_text, heading_text, ThemePalette, BENTO_GAP},
    widgets,
};

pub fn page_header(
    ui: &mut Ui,
    palette: &ThemePalette,
    title: &str,
    subtitle: Option<&str>,
    right_actions: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(heading_text(title, 20.0, palette.text_primary));
            if let Some(sub) = subtitle {
                ui.label(body_text(sub, 12.5, palette.text_secondary));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), right_actions);
    });
    ui.add_space(BENTO_GAP);
}

pub fn card_gap(ui: &mut Ui) {
    ui.add_space((BENTO_GAP - ui.spacing().item_spacing.y).max(0.0));
}

pub fn section(
    ui: &mut Ui,
    palette: &ThemePalette,
    title: &str,
    icon: Option<Icon>,
    contents: impl FnOnce(&mut Ui),
) {
    prepare_section(ui, palette, title, icon, contents).end(ui);
}

fn prepare_section(
    ui: &mut Ui,
    palette: &ThemePalette,
    title: &str,
    icon: Option<Icon>,
    contents: impl FnOnce(&mut Ui),
) -> egui::frame::Prepared {
    let mut card = widgets::card(palette).begin(ui);
    let ui = &mut card.content_ui;
    ui.set_min_width(ui.available_width());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if let Some(icon) = icon {
            ui.add(icon_16(icon, palette.text_secondary));
        }
        ui.label(heading_text(title, 15.0, palette.text_primary));
    });
    ui.add_space(8.0);
    contents(ui);
    card
}

pub fn form_row_label(ui: &mut Ui, palette: &ThemePalette, name: &str) {
    // allocate_ui_with_layout alone shrinks to the measured label width.
    let width = (ui.available_width() - 152.0).clamp(0.0, 152.0);
    ui.allocate_ui_with_layout(
        vec2(width, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.label(body_text(name, 13.0, palette.text_secondary));
        },
    );
}

pub fn text_field(
    ui: &mut Ui,
    palette: &ThemePalette,
    name: &str,
    value: &mut String,
    secret: bool,
) {
    ui.horizontal(|ui| {
        form_row_label(ui, palette, name);
        let width = ui.available_width().clamp(140.0, 285.0);
        ui.add(
            TextEdit::singleline(value)
                .password(secret)
                .desired_width(width)
                .margin(Margin::symmetric(8, 5)),
        );
    });
}

pub fn number<T: egui::emath::Numeric>(
    ui: &mut Ui,
    palette: &ThemePalette,
    label: &str,
    number: &mut T,
    range: std::ops::RangeInclusive<T>,
    suffix: &str,
) {
    ui.horizontal(|ui| {
        form_row_label(ui, palette, label);
        ui.scope(|ui| {
            ui.style_mut().override_text_style = Some(egui::TextStyle::Monospace);
            ui.add(DragValue::new(number).range(range).suffix(suffix));
        });
    });
}

pub fn choice(
    ui: &mut Ui,
    palette: &ThemePalette,
    label: &str,
    value: &mut String,
    options: &[&str],
) {
    ui.horizontal(|ui| {
        form_row_label(ui, palette, label);
        let width = ui.available_width().clamp(120.0, 200.0);
        egui::ComboBox::from_id_salt(label)
            .selected_text(body_text(value.as_str(), 13.0, palette.text_primary))
            .width(width)
            .show_ui(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let row_w = width.max(150.0);
                for &option in options {
                    let selected = value == option;
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(row_w, 26.0), Sense::click());
                    if ui.is_rect_visible(rect) {
                        let fill = if selected {
                            palette.bg_elevated
                        } else if response.hovered() {
                            palette.bg_hover
                        } else {
                            Color32::TRANSPARENT
                        };
                        if fill != Color32::TRANSPARENT {
                            ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
                        }
                        if selected {
                            ui.painter().rect_stroke(
                                rect,
                                CornerRadius::same(6),
                                Stroke::new(1.0_f32, palette.border_hairline),
                                StrokeKind::Inside,
                            );
                            ui.painter().circle_filled(
                                pos2(rect.left() + 10.0, rect.center().y),
                                3.0,
                                palette.accent_ok,
                            );
                        }
                        let fg = if selected {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        };
                        let galley =
                            ui.painter()
                                .layout_no_wrap(option.to_string(), body_font(13.0), fg);
                        ui.painter().galley(
                            pos2(rect.left() + 20.0, rect.center().y - galley.size().y * 0.5),
                            galley,
                            fg,
                        );
                    }
                    if response.clicked() {
                        *value = option.into();
                        ui.close_menu();
                    }
                }
            });
    });
}

pub fn string_list(
    ui: &mut Ui,
    palette: &ThemePalette,
    label: &str,
    values: &mut Vec<String>,
    secret: bool,
) {
    ui.horizontal(|ui| {
        ui.label(body_text(label, 13.0, palette.text_secondary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if icons::labeled_button(
                ui,
                Icon::Plus,
                "添加",
                palette.text_primary,
                palette.bg_elevated,
                palette.border_hairline,
            )
            .clicked()
            {
                values.push(String::new());
            }
        });
    });
    egui::Frame::new()
        .fill(palette.bg_elevated)
        .stroke(Stroke::new(1.0_f32, palette.border_hairline))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if values.is_empty() {
                ui.label(body_text("暂无条目", 12.5, palette.text_muted));
            }
            let mut remove = None;
            for (idx, value) in values.iter_mut().enumerate() {
                ui.push_id(idx, |ui| {
                    ui.horizontal(|ui| {
                        let input_w =
                            (ui.available_width() - ui.spacing().item_spacing.x - 26.0 - 16.0)
                                .max(80.0);
                        ui.add(
                            TextEdit::singleline(value)
                                .password(secret)
                                .desired_width(input_w)
                                .margin(Margin::symmetric(8, 5)),
                        );
                        if icons::icon_button(
                            ui,
                            Icon::Trash,
                            14.0,
                            26.0,
                            palette.text_secondary,
                            false,
                            Color32::TRANSPARENT,
                            palette.pill_bg(palette.accent_danger),
                            palette.accent_danger,
                            Some(palette.pill_border(palette.accent_danger)),
                            "移除",
                        )
                        .clicked()
                        {
                            remove = Some(idx);
                        }
                    });
                });
            }
            if let Some(idx) = remove {
                values.remove(idx);
            }
        });
}
