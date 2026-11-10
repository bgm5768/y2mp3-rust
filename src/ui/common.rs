//! Shared UI helpers.

use egui::Color32;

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
