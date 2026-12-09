pub mod dashboard;
pub mod history;
pub mod notify;
pub mod power;
pub mod settings;

use eframe::egui::{self, DragValue, RichText, TextEdit, Ui};
use river3_ipc::EventRecord;

use crate::{
    theme::Palette,
    widgets::{card, mono},
};

pub fn heading(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).size(25.0).strong());
}

pub fn section(ui: &mut Ui, palette: &Palette, title: &str, contents: impl FnOnce(&mut Ui)) {
    card(palette).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(title).size(16.0).strong());
        contents(ui);
    });
    ui.add_space(3.0);
}

pub fn text_field(ui: &mut Ui, name: &str, value: &mut String, secret: bool) {
    ui.horizontal(|ui| {
        ui.add_sized([125.0, 24.0], egui::Label::new(name));
        ui.add(
            TextEdit::singleline(value)
                .password(secret)
                .desired_width(285.0),
        );
    });
}

pub fn number<T: egui::emath::Numeric>(
    ui: &mut Ui,
    label: &str,
    number: &mut T,
    range: std::ops::RangeInclusive<T>,
    suffix: &str,
) {
    ui.horizontal(|ui| {
        ui.add_sized([125.0, 24.0], egui::Label::new(label));
        ui.add(DragValue::new(number).range(range).suffix(suffix));
    });
}

pub fn choice(ui: &mut Ui, label: &str, value: &mut String, options: &[&str]) {
    ui.horizontal(|ui| {
        ui.add_sized([125.0, 24.0], egui::Label::new(label));
        egui::ComboBox::from_id_salt(label)
            .selected_text(value.as_str())
            .show_ui(ui, |ui| {
                for &option in options {
                    if ui.selectable_label(value == option, option).clicked() {
                        *value = option.into();
                    }
                }
            });
    });
}

pub fn string_list(ui: &mut Ui, label: &str, values: &mut Vec<String>, secret: bool) {
    ui.group(|ui| {
        ui.label(label);
        let mut remove = None;
        for (idx, value) in values.iter_mut().enumerate() {
            ui.push_id(idx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(value)
                            .password(secret)
                            .desired_width(280.0),
                    );
                    if ui.small_button("移除").clicked() {
                        remove = Some(idx);
                    }
                });
            });
        }
        if let Some(idx) = remove {
            values.remove(idx);
        }
        if ui.small_button("添加").clicked() {
            values.push(String::new());
        }
    });
}

pub fn event_table<'a>(
    ui: &mut Ui,
    palette: &Palette,
    records: impl Iterator<Item = &'a EventRecord>,
) {
    let mut records = records.peekable();
    if records.peek().is_none() {
        ui.label(RichText::new("暂无事件记录").color(palette.text_muted));
        return;
    }
    egui::Grid::new("event-log-table")
        .num_columns(4)
        .spacing([12.0, 6.0])
        .striped(true)
        .show(ui, |ui| {
            for label in ["时间", "设备", "事件", "详情"] {
                ui.label(RichText::new(label).strong().color(palette.text_secondary));
            }
            ui.end_row();
            for event in records {
                ui.label(mono(&event.time_local, 11.0, palette.text_secondary));
                ui.label(&event.device_id);
                let color = match event.kind.as_str() {
                    "outage" => palette.red,
                    "recovery" => palette.green,
                    _ if event.level.eq_ignore_ascii_case("warn") => palette.amber,
                    _ => palette.text_primary,
                };
                ui.label(RichText::new(&event.title).color(color))
                    .on_hover_text(&event.kind);
                ui.add(egui::Label::new(&event.body).truncate())
                    .on_hover_text(&event.body);
                ui.end_row();
            }
        });
}
