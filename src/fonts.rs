//! Font loading.
//!
//! egui ships with Latin-only fonts, so Korean text renders as tofu boxes
//! unless we register a CJK capable font. We look for a system font
//! (Malgun Gothic, Noto Sans KR, Apple SD Gothic Neo, ...) and fall back to
//! a font bundled in `resources/fonts` when present.

use std::path::{Path, PathBuf};

use egui::FontData;

/// Candidate system fonts, ordered by preference.
/// (file name, display name)
const SYSTEM_CANDIDATES: &[(&str, &str)] = &[
    ("C:\\Windows\\Fonts\\malgun.ttf", "MalgunGothic"),
    ("C:\\Windows\\Fonts\\NotoSansKR-VF.ttf", "NotoSansKR"),
    ("C:\\Windows\\Fonts\\NotoSansKR-Regular.otf", "NotoSansKR"),
    ("C:\\Windows\\Fonts\\gulim.ttf", "Gulim"),
    ("C:\\Windows\\Fonts\\gulim.ttc", "Gulim"),
    ("/System/Library/Fonts/AppleSDGothicNeo.ttc", "AppleGothic"),
    ("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc", "NotoSansCJK"),
    ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", "NotoSansCJK"),
    ("/usr/share/fonts/truetype/nanum/NotoSansKR-Regular.ttf", "NotoSansKR"),
];

/// Bold variants, tried alongside the regular font.
const BOLD_CANDIDATES: &[(&str, &str)] = &[
    ("C:\\Windows\\Fonts\\malgunbd.ttf", "MalgunGothicBold"),
    ("C:\\Windows\\Fonts\\NotoSansKR-VF.ttf", "NotoSansKR"),
];

/// Emoji font (egui already ships NotoEmoji, this adds the color one).
const EMOJI_CANDIDATES: &[(&str, &str)] =
    &[("C:\\Windows\\Fonts\\seguiemj.ttf", "SegoeUIEmoji")];

/// Symbol font: covers arrows such as ⬇ ⬆ ⏮ ⏭ ⏸ and other pictographs.
const SYMBOL_CANDIDATES: &[(&str, &str)] = &[
    ("C:\\Windows\\Fonts\\seguisym.ttf", "SegoeUISymbol"),
    ("C:\\Windows\\Fonts\\symbol.ttf", "Symbol"),
    ("/System/Library/Fonts/Apple Symbols.ttf", "AppleSymbols"),
    ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "DejaVuSans"),
];

/// Fonts shipped with the app.
const BUNDLED: &[(&str, &str)] = &[("resources/fonts/KoreanFont.ttf", "KoreanBundled")];

/// Register the CJK fonts with egui.
pub fn setup(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    let mut registered_regular = false;

    // 1) Bundled fonts (highest priority so the app looks the same everywhere).
    for (path, name) in BUNDLED {
        if let Some(data) = read_font(Path::new(path)) {
            fonts
                .font_data
                .insert((*name).to_string(), FontData::from_owned(data).into());
            push_family(&mut fonts, name, false);
            push_family(&mut fonts, name, true);
            registered_regular = true;
            break;
        }
    }

    // 2) System fonts.
    if !registered_regular {
        for (path, name) in SYSTEM_CANDIDATES {
            if let Some(data) = read_font(Path::new(path)) {
                fonts
                    .font_data
                    .insert((*name).to_string(), FontData::from_owned(data).into());
                push_family(&mut fonts, name, false);
                push_family(&mut fonts, name, true);
                break;
            }
        }
    }

    // Bold variant (optional).
    for (path, name) in BOLD_CANDIDATES {
        if let Some(data) = read_font(Path::new(path)) {
            fonts
                .font_data
                .insert((*name).to_string(), FontData::from_owned(data).into());
            push_family(&mut fonts, name, true);
            break;
        }
    }

    // 3) Emoji (optional).
    for (path, name) in EMOJI_CANDIDATES {
        if let Some(data) = read_font(Path::new(path)) {
            fonts
                .font_data
                .insert((*name).to_string(), FontData::from_owned(data).into());
            push_family(&mut fonts, name, false);
            break;
        }
    }

    // 4) Symbols (arrows, media control glyphs, ...).
    for (path, name) in SYMBOL_CANDIDATES {
        if let Some(data) = read_font(Path::new(path)) {
            fonts
                .font_data
                .insert((*name).to_string(), FontData::from_owned(data).into());
            push_family(&mut fonts, name, false);
            push_family(&mut fonts, name, true);
            break;
        }
    }

    ctx.set_fonts(fonts);
}

/// Append a font to the proportional and monospace families so that any
/// glyph missing from the default font falls back to it.
fn push_family(fonts: &mut egui::FontDefinitions, name: &str, monospace: bool) {
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        if !family.iter().any(|f| f == name) {
            family.push(name.to_string());
        }
    }
    if monospace {
        if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
            if !family.iter().any(|f| f == name) {
                family.push(name.to_string());
            }
        }
    }
}

/// Read a font file, also looking next to the executable.
fn read_font(path: &Path) -> Option<Vec<u8>> {
    if let Ok(bytes) = std::fs::read(path) {
        if !bytes.is_empty() {
            return Some(bytes);
        }
    }

    // <exe dir>/resources/fonts/<file name>
    if let Ok(current) = std::env::current_exe() {
        if let Some(dir) = current.parent() {
            let candidate: PathBuf = dir.join("resources").join("fonts").join(file_name(path));
            if let Ok(bytes) = std::fs::read(candidate) {
                if !bytes.is_empty() {
                    return Some(bytes);
                }
            }
        }
    }

    None
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}
