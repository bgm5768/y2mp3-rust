//! Shared UI helpers.

use egui::{Color32, Response, RichText, Stroke, Style, Ui, Vec2, Visuals};

pub fn accent() -> Color32 {
    Color32::from_rgb(139, 92, 246)
}

pub fn accent_hover() -> Color32 {
    Color32::from_rgb(156, 116, 250)
}

/// Accent tint for drop targets and ticked rows.
pub fn accent_soft() -> Color32 {
    Color32::from_rgba_unmultiplied(139, 92, 246, 38)
}

/// Background of the selected row or folder.
pub fn selected_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(139, 92, 246, 56)
}

pub fn hover_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 12)
}

/// Panels that sit on the window background.
pub fn surface() -> Color32 {
    Color32::from_rgb(24, 24, 30)
}

/// Thin separators.
pub fn line() -> Color32 {
    Color32::from_rgb(40, 40, 50)
}

pub fn text_strong() -> Color32 {
    Color32::from_rgb(240, 240, 245)
}

pub fn subtle() -> Color32 {
    Color32::from_rgb(170, 170, 185)
}

pub fn muted() -> Color32 {
    Color32::from_rgb(128, 128, 145)
}

pub fn ok_color() -> Color32 {
    Color32::from_rgb(52, 211, 153)
}

pub fn warn_color() -> Color32 {
    Color32::from_rgb(251, 191, 36)
}

pub fn err_color() -> Color32 {
    Color32::from_rgb(248, 113, 113)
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

/// Apply the app's dark theme (deep navy with a violet accent).
pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    let text = Color32::from_rgb(222, 222, 232);
    visuals.window_fill = Color32::from_rgb(22, 22, 28);
    visuals.panel_fill = Color32::from_rgb(16, 16, 21);
    visuals.faint_bg_color = Color32::from_rgb(26, 26, 33);
    visuals.extreme_bg_color = Color32::from_rgb(12, 12, 16);
    visuals.code_bg_color = Color32::from_rgb(30, 30, 38);
    visuals.warn_fg_color = warn_color();
    visuals.error_fg_color = err_color();
    visuals.hyperlink_color = accent_hover();
    visuals.override_text_color = None;
    visuals.window_stroke = Stroke::new(1.0_f32, line());

    let rounding: egui::Rounding = 8.0.into();
    visuals.widgets.noninteractive.bg_fill = surface();
    visuals.widgets.noninteractive.weak_bg_fill = surface();
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, line());
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, text);
    visuals.widgets.noninteractive.rounding = rounding;

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(34, 34, 43);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(34, 34, 43);
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, text);
    visuals.widgets.inactive.rounding = rounding;

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(46, 46, 58);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(46, 46, 58);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(70, 70, 88));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.hovered.rounding = rounding;

    visuals.widgets.active.bg_fill = accent();
    visuals.widgets.active.weak_bg_fill = accent();
    visuals.widgets.active.bg_stroke = Stroke::NONE;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.rounding = rounding;

    visuals.widgets.open.bg_fill = Color32::from_rgb(40, 36, 60);
    visuals.widgets.open.weak_bg_fill = Color32::from_rgb(40, 36, 60);
    visuals.widgets.open.rounding = rounding;

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(139, 92, 246, 90);
    visuals.selection.stroke = Stroke::new(1.0_f32, accent_hover());
    visuals.slider_trailing_fill = true;
    visuals.window_rounding = 12.0.into();
    visuals.menu_rounding = 10.0.into();
    visuals.window_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 8.0),
        blur: 28.0,
        spread: 0.0,
        color: Color32::from_black_alpha(120),
    };
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 4.0),
        blur: 14.0,
        spread: 0.0,
        color: Color32::from_black_alpha(100),
    };

    ctx.set_visuals(visuals);

    // Spacing / typography.
    let mut style: Style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.window_margin = 16.0.into();
    style.spacing.menu_margin = 8.0.into();
    style.spacing.indent = 16.0;
    style.spacing.interact_size.y = 26.0;
    ctx.set_style(style);
}
