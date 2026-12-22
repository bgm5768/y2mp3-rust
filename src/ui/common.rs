//! Shared UI helpers.

use egui::{Color32, Response, RichText, Stroke, Style, Ui, Vec2, Visuals};

use std::sync::atomic::{AtomicBool, Ordering};

/// Light theme on/off. Every colour below follows it.
static LIGHT: AtomicBool = AtomicBool::new(false);

pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// Switch the theme and repaint everything in the new colours.
pub fn set_light(ctx: &egui::Context, light: bool) {
    LIGHT.store(light, Ordering::Relaxed);
    // Without this egui goes back to the Windows theme and drops our colours.
    ctx.set_theme(if light { egui::Theme::Light } else { egui::Theme::Dark });
    apply_theme(ctx);
}

/// Pick the dark or the light value.
fn pick(dark: Color32, light: Color32) -> Color32 {
    if is_light() {
        light
    } else {
        dark
    }
}

pub fn accent() -> Color32 {
    pick(Color32::from_rgb(139, 92, 246), Color32::from_rgb(124, 77, 235))
}

pub fn accent_hover() -> Color32 {
    pick(Color32::from_rgb(156, 116, 250), Color32::from_rgb(109, 62, 220))
}

/// Accent tint for drop targets and ticked rows.
pub fn accent_soft() -> Color32 {
    pick(
        Color32::from_rgba_unmultiplied(139, 92, 246, 38),
        Color32::from_rgba_unmultiplied(124, 77, 235, 28),
    )
}

/// Background of the selected row or folder.
pub fn selected_fill() -> Color32 {
    pick(
        Color32::from_rgba_unmultiplied(139, 92, 246, 56),
        Color32::from_rgb(232, 226, 253),
    )
}

pub fn hover_fill() -> Color32 {
    pick(
        Color32::from_rgba_unmultiplied(255, 255, 255, 12),
        Color32::from_rgba_unmultiplied(0, 0, 0, 10),
    )
}

/// Panels that sit on the window background.
pub fn surface() -> Color32 {
    pick(Color32::from_rgb(24, 24, 30), Color32::from_rgb(255, 255, 255))
}

/// Background of the left navigation.
pub fn sidebar_fill() -> Color32 {
    pick(Color32::from_rgb(12, 12, 16), Color32::from_rgb(240, 240, 246))
}

/// Thin separators.
pub fn line() -> Color32 {
    pick(Color32::from_rgb(40, 40, 50), Color32::from_rgb(224, 224, 233))
}

pub fn text_strong() -> Color32 {
    pick(Color32::from_rgb(240, 240, 245), Color32::from_rgb(22, 22, 30))
}

pub fn subtle() -> Color32 {
    pick(Color32::from_rgb(170, 170, 185), Color32::from_rgb(78, 78, 96))
}

pub fn muted() -> Color32 {
    pick(Color32::from_rgb(128, 128, 145), Color32::from_rgb(118, 118, 136))
}

pub fn ok_color() -> Color32 {
    pick(Color32::from_rgb(52, 211, 153), Color32::from_rgb(5, 150, 105))
}

pub fn warn_color() -> Color32 {
    pick(Color32::from_rgb(251, 191, 36), Color32::from_rgb(202, 110, 4))
}

pub fn err_color() -> Color32 {
    pick(Color32::from_rgb(248, 113, 113), Color32::from_rgb(220, 38, 38))
}

/// Big page title with a short line under it.
pub fn page_header(ui: &mut Ui, title: &str, subtitle: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(title).size(22.0).strong().color(text_strong()));
    if !subtitle.is_empty() {
        ui.label(RichText::new(subtitle).size(13.0).color(muted()));
    }
    ui.add_space(10.0);
}

/// A rounded panel that groups one section of a page.
pub fn card() -> egui::Frame {
    egui::Frame::none()
        .fill(surface())
        .stroke(Stroke::new(1.0_f32, line()))
        .rounding(12.0)
        .inner_margin(egui::Margin::symmetric(16.0, 14.0))
}

/// Draw a card that takes the full width.
pub fn full_card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    card()
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Title (and optional help line) at the top of a card.
pub fn section_title(ui: &mut Ui, title: &str, help: &str) {
    ui.label(RichText::new(title).size(15.0).strong().color(text_strong()));
    if !help.is_empty() {
        ui.add(egui::Label::new(RichText::new(help).size(12.0).color(muted())).wrap());
    }
    ui.add_space(6.0);
}

/// Small rounded label, e.g. "설치됨".
pub fn badge(ui: &mut Ui, text: impl Into<String>, color: Color32) -> Response {
    egui::Frame::none()
        .fill(color.gamma_multiply(0.16))
        .rounding(10.0)
        .inner_margin(egui::Margin::symmetric(8.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text.into()).size(12.0).color(color));
        })
        .response
}

/// The one main action of a screen.
pub fn primary_button(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.into()).strong().color(Color32::WHITE))
        .fill(accent())
        .rounding(9.0)
        .min_size(Vec2::new(0.0, 32.0))
}

/// Two or more options side by side; returns the picked index when clicked.
pub fn segmented(ui: &mut Ui, options: &[&str], selected: usize) -> Option<usize> {
    let mut picked = None;
    egui::Frame::none()
        .fill(pick(Color32::from_rgb(14, 14, 19), Color32::from_rgb(236, 236, 243)))
        .rounding(10.0)
        .inner_margin(3.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // Keep the reading order when the parent lays out right to left.
                let mut order: Vec<usize> = (0..options.len()).collect();
                if ui.layout().prefer_right_to_left() {
                    order.reverse();
                }
                for i in order {
                    let option = &options[i];
                    let on = i == selected;
                    let text = if on {
                        RichText::new(*option).strong().color(Color32::WHITE)
                    } else {
                        RichText::new(*option).color(subtle())
                    };
                    let button = egui::Button::new(text)
                        .fill(if on { accent() } else { Color32::TRANSPARENT })
                        .stroke(Stroke::NONE)
                        .rounding(8.0)
                        .min_size(Vec2::new(72.0, 28.0));
                    if ui.add(button).clicked() && !on {
                        picked = Some(i);
                    }
                }
            });
        });
    picked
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

/// Apply the app's theme (dark navy or light, both with a violet accent).
pub fn apply_theme(ctx: &egui::Context) {
    let light = is_light();
    let mut visuals = if light { Visuals::light() } else { Visuals::dark() };
    let text = pick(Color32::from_rgb(222, 222, 232), Color32::from_rgb(34, 34, 44));
    visuals.window_fill = pick(Color32::from_rgb(22, 22, 28), Color32::from_rgb(255, 255, 255));
    visuals.panel_fill = pick(Color32::from_rgb(16, 16, 21), Color32::from_rgb(248, 248, 251));
    visuals.faint_bg_color = pick(Color32::from_rgb(26, 26, 33), Color32::from_rgb(243, 243, 248));
    visuals.extreme_bg_color = pick(Color32::from_rgb(12, 12, 16), Color32::from_rgb(255, 255, 255));
    visuals.code_bg_color = pick(Color32::from_rgb(30, 30, 38), Color32::from_rgb(238, 238, 244));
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

    let idle = pick(Color32::from_rgb(34, 34, 43), Color32::from_rgb(236, 236, 243));
    visuals.widgets.inactive.bg_fill = idle;
    visuals.widgets.inactive.weak_bg_fill = idle;
    // A faint edge so text boxes are easy to spot.
    visuals.widgets.inactive.bg_stroke =
        Stroke::new(1.0_f32, pick(Color32::from_rgb(44, 44, 56), Color32::from_rgb(218, 218, 228)));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, text);
    visuals.widgets.inactive.rounding = rounding;

    let hover = pick(Color32::from_rgb(46, 46, 58), Color32::from_rgb(226, 226, 236));
    visuals.widgets.hovered.bg_fill = hover;
    visuals.widgets.hovered.weak_bg_fill = hover;
    visuals.widgets.hovered.bg_stroke =
        Stroke::new(1.0_f32, pick(Color32::from_rgb(70, 70, 88), Color32::from_rgb(196, 196, 210)));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, text_strong());
    visuals.widgets.hovered.rounding = rounding;

    visuals.widgets.active.bg_fill = accent();
    visuals.widgets.active.weak_bg_fill = accent();
    visuals.widgets.active.bg_stroke = Stroke::NONE;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.rounding = rounding;

    let open = pick(Color32::from_rgb(40, 36, 60), Color32::from_rgb(232, 226, 252));
    visuals.widgets.open.bg_fill = open;
    visuals.widgets.open.weak_bg_fill = open;
    visuals.widgets.open.rounding = rounding;

    visuals.selection.bg_fill = pick(
        Color32::from_rgba_unmultiplied(139, 92, 246, 90),
        Color32::from_rgba_unmultiplied(124, 77, 235, 60),
    );
    visuals.selection.stroke = Stroke::new(1.0_f32, accent_hover());
    visuals.slider_trailing_fill = true;
    visuals.window_rounding = 12.0.into();
    visuals.menu_rounding = 10.0.into();
    visuals.window_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 8.0),
        blur: 28.0,
        spread: 0.0,
        color: Color32::from_black_alpha(if light { 40 } else { 120 }),
    };
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: Vec2::new(0.0, 4.0),
        blur: 14.0,
        spread: 0.0,
        color: Color32::from_black_alpha(if light { 30 } else { 100 }),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The app's own theme has to win over the one Windows is set to.
    #[test]
    fn theme_ignores_the_system_setting() {
        for (system, light) in [(egui::Theme::Light, false), (egui::Theme::Dark, true)] {
            let ctx = egui::Context::default();
            set_light(&ctx, light);
            let input = egui::RawInput { system_theme: Some(system), ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                assert_eq!(ctx.style().visuals.dark_mode, !light);
                assert_eq!(ctx.style().visuals.widgets.active.bg_fill, accent());
            });
        }
    }
}
