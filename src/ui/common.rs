//! Shared UI helpers.

use egui::{Color32, Response, RichText, Stroke, Style, Ui, Vec2, Visuals};

pub fn accent() -> Color32 {
    Color32::from_rgb(255, 50, 65)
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

/// Apply a modern dark theme to the whole app.
pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    // Palette (YouTube Music inspired): near-black with red accent.
    visuals.window_fill = Color32::from_rgb(15, 15, 15);
    visuals.panel_fill = Color32::from_rgb(24, 24, 24);
    visuals.faint_bg_color = Color32::from_rgb(32, 32, 32);
    visuals.extreme_bg_color = Color32::from_rgb(10, 10, 10);
    visuals.code_bg_color = Color32::from_rgb(32, 32, 32);
    visuals.warn_fg_color = warn_color();
    visuals.error_fg_color = err_color();
    visuals.hyperlink_color = accent();
    visuals.override_text_color = Some(Color32::from_rgb(192, 202, 245));

    visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(36, 40, 59);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(192, 202, 245));
    visuals.widgets.noninteractive.rounding = 6.0.into();
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(36, 36, 36);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(169, 177, 214));
    visuals.widgets.inactive.rounding = 6.0.into();
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(45, 45, 45);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::from_rgb(255, 255, 255));
    visuals.widgets.hovered.rounding = 6.0.into();
    visuals.widgets.active.bg_fill = accent();
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::from_rgb(255, 255, 255));
    visuals.widgets.active.rounding = 6.0.into();
    visuals.widgets.open.bg_fill = Color32::from_rgb(52, 59, 88);
    visuals.widgets.open.rounding = 6.0.into();

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(255, 50, 65, 60);
    visuals.selection.stroke = Stroke::new(1.0, accent());
    visuals.window_rounding = 10.0.into();
    visuals.menu_rounding = 8.0.into();
    visuals.window_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 4.0),
        blur: 16.0,
        spread: 0.0,
        color: Color32::from_black_alpha(80),
    };

    ctx.set_visuals(visuals);

    // Spacing / typography.
    let mut style: Style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.window_margin = 12.0.into();
    style.spacing.indent = 16.0;
    ctx.set_style(style);
}
