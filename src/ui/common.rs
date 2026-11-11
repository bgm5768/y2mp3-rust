//! Shared UI helpers.

use egui::{Color32, Response, RichText, Ui, Vec2};

pub fn accent() -> Color32 {
    Color32::from_rgb(88, 141, 255)
}

pub fn ok_color() -> Color32 {
    Color32::from_rgb(64, 200, 120)
}

pub fn warn_color() -> Color32 {
    Color32::from_rgb(240, 180, 60)
}

pub fn err_color() -> Color32 {
    Color32::from_rgb(240, 90, 90)
}

/// A single line label with an exact width.
///
/// `Ui::add_sized` centers its content (it uses `Layout::centered_and_justified`),
/// which makes long file names float in the middle of the window. This helper
/// keeps the text left aligned and truncates it with an ellipsis instead.
pub fn fixed_label(ui: &mut Ui, width: f32, height: f32, text: impl Into<egui::WidgetText>) -> Response {
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| ui.add(egui::Label::new(text).truncate()),
    )
    .inner
}

/// Same as [`fixed_label`] but keeps a rich text style.
pub fn fixed_rich_label(
    ui: &mut Ui,
    width: f32,
    height: f32,
    text: RichText,
) -> Response {
    fixed_label(ui, width, height, text)
}

/// A label that reacts to clicks.
///
/// `egui::Label` is not interactive by default, so `Response::clicked()` is
/// always false for it. Tree rows have to opt into the click sense.
pub fn fixed_clickable_label(
    ui: &mut Ui,
    width: f32,
    height: f32,
    text: impl Into<egui::WidgetText>,
) -> Response {
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add(egui::Label::new(text).truncate().sense(egui::Sense::click()))
        },
    )
    .inner
}

/// Width of the remaining space, never smaller than `min`.
pub fn remaining_width(ui: &Ui, reserve: f32, min: f32) -> f32 {
    (ui.available_width() - reserve).max(min)
}
