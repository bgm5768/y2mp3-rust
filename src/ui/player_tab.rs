//! Player tab: depth based directory listing and playback controls.

use egui::RichText;

use crate::library::{self, FolderNode, Track, TreeRow};
use crate::player::{format_time, OrderMode, Player, RepeatMode};

fn text_color(ui: &egui::Ui) -> egui::Color32 {
    ui.visuals().text_color()
}

pub struct PlayerTabState {
    pub search: String,
    pub sort_by_title: bool,
    pub expanded: Vec<String>,
    pub selected: Option<usize>,
    /// Last playback problem (e.g. a file that could not be decoded).
    pub status: String,
    /// The play queue (built by the AI or by the user).
    pub queue: Vec<Track>,
    /// Let the assistant pick the next song when the queue runs out.
    pub auto_dj: bool,
}

impl Default for PlayerTabState {
    fn default() -> Self {
        Self {
            search: String::new(),
            sort_by_title: false,
            expanded: Vec::new(),
            selected: None,
            status: String::new(),
            queue: Vec::new(),
            auto_dj: false,
        }
    }
}

pub struct PlayerTabView<'a> {
    pub tracks: &'a [Track],
    pub tree: &'a FolderNode,
    pub player: &'a mut Player,
    pub state: &'a mut PlayerTabState,
    pub queue: Vec<Track>,
    pub on_open_folder: &'a str,
    pub thumbnail_bytes: Option<&'a std::collections::HashMap<String, Vec<u8>>>,
    pub thumbnail_textures: Option<&'a mut std::collections::HashMap<String, egui::TextureHandle>>,
}

impl PlayerTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) {
        // ---- toolbar -------------------------------------------------
        ui.horizontal(|ui| {
            ui.heading("MP3 플레이어");
            ui.label(
                RichText::new(format!("{}곡", self.tracks.len()))
                    .color(crate::ui::common::accent()),
            );
            if ui.button("📂 폴더 열기").clicked() {
                if let Ok(path) = std::path::Path::new(self.on_open_folder).canonicalize() {
                    let _ = open::that(path);
                }
            }
        });

        // ---- search + sort --------------------------------------------
        let search_width = (ui.available_width() - 200.0).clamp(100.0, 420.0);
        // Wrapped so the sort buttons move to the next line instead of being
        // cut off in a narrow window.
        ui.horizontal_wrapped(|ui| {
            ui.label("🔍");
            ui.add(
                egui::TextEdit::singleline(&mut self.state.search)
                    .hint_text("검색")
                    .desired_width(search_width),
            );
            if ui.selectable_label(self.state.sort_by_title, "제목순").clicked() {
                self.state.sort_by_title = true;
            }
            if ui.selectable_label(!self.state.sort_by_title, "최신순").clicked() {
                self.state.sort_by_title = false;
            }
        });

        ui.separator();

        // ---- playback controls (always visible, above the scroll area) --
        self.show_controls(ui);

        if !self.state.status.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new(&self.state.status).color(crate::ui::common::err_color()),
                )
                .wrap(),
            );
        }

        // ---- Now playing card -----------------------------------------
        self.show_now_playing(ui);

        // Queue + auto DJ.
        ui.horizontal_wrapped(|ui| {
            let queue_len = self.state.queue.len();
            if queue_len > 0 {
                ui.label(RichText::new(format!("큐 {queue_len}곡")).small());
                if ui.button("큐 비우기").clicked() {
                    self.state.queue.clear();
                }
            }
            ui.checkbox(&mut self.state.auto_dj, "AI 자동 DJ");
            if self.state.auto_dj {
                ui.label(
                    RichText::new("곡이 끝나면 AI가 다음 곡을 고릅니다")
                        .small()
                        .color(egui::Color32::GRAY),
                );
            }
        });

        ui.separator();

        // ---- tree (scrolls, the controls stay visible) -----------------
        self.show_tree(ui);
    }

    fn show_now_playing(&mut self, ui: &mut egui::Ui) {
        let current_path = self.player.current_path().to_string();
        if current_path.is_empty() {
            return;
        }
        let streaming = self.player.is_stream();
        let track = self.tracks.iter().find(|t| t.path == current_path).cloned();
        let title = if streaming {
            self.player.display_title()
        } else {
            track
                .as_ref()
                .map(|t| {
                    if t.title.is_empty() {
                        t.file_name.clone()
                    } else {
                        t.title.clone()
                    }
                })
                .unwrap_or_else(|| {
                    current_path
                        .rsplit(['\\', '/'])
                        .next()
                        .unwrap_or(&current_path)
                        .to_string()
                })
        };
        let artist = track.as_ref().map(|t| t.artist.clone()).unwrap_or_default();
        let album = track.as_ref().map(|t| t.album.clone()).unwrap_or_default();

        egui::Frame::group(ui.style())
            .inner_margin(10.0)
            .fill(ui.visuals().faint_bg_color)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Thumbnail.
                    let size = egui::vec2(96.0, 96.0);
                    let mut drawn = false;
                    if let Some(map) = self.thumbnail_textures.as_ref() {
                        if let Some(tex) = map.get(&current_path) {
                            ui.add(egui::Image::new(tex).fit_to_exact_size(size));
                            drawn = true;
                        }
                    }
                    if !drawn {
                        if let Some(map) = self.thumbnail_bytes.as_ref() {
                            if let Some(bytes) = map.get(&current_path) {
                                if let Ok(img) = image::load_from_memory(bytes) {
                                    let rgba = img.to_rgba8();
                                    let (w, h) = rgba.dimensions();
                                    let color_img = egui::ColorImage::from_rgba_unmultiplied(
                                        [w as usize, h as usize],
                                        rgba.as_flat_samples().as_slice(),
                                    );
                                    let tex = ui.ctx().load_texture(
                                        format!("thumb-{}", current_path),
                                        color_img,
                                        egui::TextureOptions::LINEAR,
                                    );
                                    if let Some(map) = self.thumbnail_textures.as_mut() {
                                        map.insert(current_path.clone(), tex.clone());
                                    }
                                    ui.add(egui::Image::new(&tex).fit_to_exact_size(size));
                                    drawn = true;
                                }
                            }
                        }
                    }
                    if !drawn {
                        // Placeholder.
                        ui.allocate_ui_with_layout(
                            size,
                            egui::Layout::centered_and_justified(egui::Direction::TopDown),
                            |ui| {
                                ui.label(RichText::new("♪").size(36.0).color(egui::Color32::GRAY));
                            },
                        );
                    }

                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&title).strong().size(16.0));
                        if streaming {
                            ui.label(
                                RichText::new("YouTube 스트리밍 · 광고 없음")
                                    .color(crate::ui::common::accent()),
                            );
                        } else {
                            if !artist.is_empty() {
                                ui.label(RichText::new(&artist).color(egui::Color32::GRAY));
                            }
                            if !album.is_empty() {
                                ui.label(RichText::new(&album).small().color(egui::Color32::GRAY));
                            }
                        }
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                if streaming {
                                    "실시간"
                                } else if self.player.is_playing() {
                                    "재생 중"
                                } else {
                                    "정지"
                                },
                                crate::player::format_time(self.player.duration())
                            ))
                            .small()
                            .color(crate::ui::common::accent()),
                        );
                    });
                });
            });
        ui.add_space(4.0);
    }

    fn show_tree(&mut self, ui: &mut egui::Ui) {
        let expanded = self.state.expanded.clone();
        let is_expanded = move |path: &str| expanded.iter().any(|p| p == path);
        let rows = library::flatten_tree(self.tree, &is_expanded, self.state.search.trim());

        if rows.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new("표시할 항목이 없습니다. 다른 검색어를 시도해보세요.")
                        .color(egui::Color32::GRAY),
                )
                .wrap(),
            );
            return;
        }

        // Compute the label width once, from the panel width, so long names are
        // truncated instead of overflowing the window.
        let name_width = (ui.available_width() - 240.0).max(80.0);

        let mut to_toggle: Option<String> = None;

        egui::ScrollArea::vertical()
            .id_salt("player-tree")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for row in rows {
                    match row {
                        TreeRow::Folder {
                            depth,
                            path,
                            name,
                            count,
                            expanded: is_open,
                        } => {
                            let indent = 12.0 + depth as f32 * 16.0;
                            let arrow = if is_open { "▾" } else { "▸" };
                            let label = RichText::new(format!("{arrow} {name}"))
                                .strong()
                                .color(text_color(ui));
                            ui.horizontal(|ui| {
                                ui.add_space(indent);
                                // Clicking the folder (arrow, name or count)
                                // opens and closes it.
                                let response = crate::ui::common::fixed_clickable_label(
                                    ui,
                                    name_width,
                                    20.0,
                                    label,
                                );
                                if response.clicked() {
                                    to_toggle = Some(path.clone());
                                }
                                response.on_hover_text(&path);
                                let count_response = ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{count}곡"))
                                            .small()
                                            .color(egui::Color32::GRAY),
                                    )
                                    .sense(egui::Sense::click()),
                                );
                                if count_response.clicked() {
                                    to_toggle = Some(path.clone());
                                }
                            });
                        }
                        TreeRow::Track { depth, track } => {
                            let indent = 12.0 + depth as f32 * 16.0;
                            let is_current = self.player.current_path() == track.path;
                            let color = if is_current {
                                crate::ui::common::accent()
                            } else {
                                text_color(ui)
                            };
                            let title = RichText::new(
                                if track.title.is_empty() {
                                    track.file_name.as_str()
                                } else {
                                    track.title.as_str()
                                },
                            )
                            .color(color);

                            ui.horizontal(|ui| {
                                ui.add_space(indent);
                                let response = crate::ui::common::fixed_clickable_label(
                                    ui,
                                    name_width,
                                    20.0,
                                    title,
                                );
                                if response.clicked() {
                                    if let Err(e) = self.player.play_file(&track.path) {
                                        self.state.status = format!("재생할 수 없습니다: {e}");
                                    } else {
                                        self.state.status.clear();
                                    }
                                }
                                response.on_hover_text(&track.path);
                                ui.label(
                                    RichText::new(track.ext.to_uppercase())
                                        .small()
                                        .color(egui::Color32::GRAY),
                                );
                            });
                        }
                    }
                }
            });

        if let Some(path) = to_toggle {
            if self.state.expanded.iter().any(|p| *p == path) {
                self.state.expanded.retain(|p| *p != path);
            } else {
                self.state.expanded.push(path);
            }
        }
    }

    fn show_controls(&mut self, ui: &mut egui::Ui) {
        let position = self.player.position();
        let duration = self.player.duration();
        let streaming = self.player.is_stream();
        let mut seek = if duration.as_secs_f32() > 0.0 {
            position.as_secs_f32() / duration.as_secs_f32()
        } else {
            0.0
        };
        let mut seek_requested: Option<std::time::Duration> = None;

        // Transport row: buttons first (left aligned) so they never get
        // pushed out of the window when the text is long. Wrapped so the
        // seek slider moves to the next line in a narrow window (sidebar).
        ui.horizontal_wrapped(|ui| {
            if ui.button("▶▶").clicked() {
                self.play_next();
            }
            if ui.button("◀◀").clicked() {
                self.play_previous();
            }
            if ui.button(if self.player.is_playing() { "❙❙" } else { "▶" }).clicked() {
                self.player.toggle();
            }
            if ui.button("■").clicked() {
                self.player.stop();
            }

            ui.label(format_time(position));
            if streaming {
                ui.add(
                    egui::ProgressBar::new(seek)
                        .desired_width(seek_width(ui))
                        .show_percentage(),
                );
            } else if ui
                .add(egui::Slider::new(&mut seek, 0.0..=1.0).show_value(false))
                .drag_stopped()
            {
                seek_requested = Some(std::time::Duration::from_secs_f32(
                    (seek * duration.as_secs_f32()).max(0.0),
                ));
            }
            ui.label(format_time(duration));
        });

        // Volume row.
        ui.horizontal(|ui| {
            ui.label("🔈");
            let mut volume = self.player.volume();
            if ui
                .add(egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false))
                .changed()
            {
                self.player.set_volume(volume);
            }
        });

        // Modes row (wraps in narrow windows).
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_label("재생 순서")
                .selected_text(match self.player.order_mode() {
                    OrderMode::Normal => "순서대로",
                    OrderMode::Shuffle => "셔플",
                })
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(self.player.order_mode() == OrderMode::Normal, "순서대로")
                        .clicked()
                    {
                        self.player.set_order_mode(OrderMode::Normal);
                    }
                    if ui
                        .selectable_label(self.player.order_mode() == OrderMode::Shuffle, "셔플")
                        .clicked()
                    {
                        self.player.set_order_mode(OrderMode::Shuffle);
                    }
                });

            egui::ComboBox::from_label("반복 동작")
                .selected_text(match self.player.repeat_mode() {
                    RepeatMode::StopCurrent => "현재 곡만",
                    RepeatMode::RepeatOne => "현재 곡 반복",
                    RepeatMode::PlayThrough => "목록까지",
                    RepeatMode::RepeatQueue => "무한 반복",
                })
                .show_ui(ui, |ui| {
                    let modes = [
                        (RepeatMode::StopCurrent, "현재 곡만"),
                        (RepeatMode::RepeatOne, "현재 곡 반복"),
                        (RepeatMode::PlayThrough, "목록까지"),
                        (RepeatMode::RepeatQueue, "무한 반복"),
                    ];
                    for (mode, label) in modes {
                        if ui
                            .selectable_label(self.player.repeat_mode() == mode, label)
                            .clicked()
                        {
                            self.player.set_repeat_mode(mode);
                        }
                    }
                });
        });

        if let Some(target) = seek_requested {
            self.player.seek(target);
        }
    }

    pub fn play_next(&mut self) {
        let queue = if self.state.queue.is_empty() {
            &self.queue
        } else {
            &self.state.queue
        };
        if queue.is_empty() {
            return;
        }
        let index = match queue.iter().position(|t| t.path == self.player.current_path()) {
            Some(i) => (i + 1) % queue.len(),
            None => 0,
        };
        let path = queue[index].path.clone();
        if let Err(e) = self.player.play_file(&path) {
            self.state.status = format!("재생할 수 없습니다: {e}");
        } else {
            self.state.status.clear();
        }
    }

    pub fn play_previous(&mut self) {
        let queue = if self.state.queue.is_empty() {
            &self.queue
        } else {
            &self.state.queue
        };
        if queue.is_empty() {
            return;
        }
        let index = match queue.iter().position(|t| t.path == self.player.current_path()) {
            Some(i) if i > 0 => i - 1,
            Some(_) => queue.len() - 1,
            None => 0,
        };
        let path = queue[index].path.clone();
        if let Err(e) = self.player.play_file(&path) {
            self.state.status = format!("재생할 수 없습니다: {e}");
        } else {
            self.state.status.clear();
        }
    }
}

/// Seek bar width that adapts to the window size.
#[allow(dead_code)]
fn seek_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() * 0.4).clamp(80.0, 320.0)
}
