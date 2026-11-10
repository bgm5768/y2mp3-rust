//! Player tab: shows the music directory tree and playback controls.

use egui::{Align, Layout, RichText};

use crate::library::{self, FolderNode, Track};
use crate::player::{format_time, OrderMode, Player, RepeatMode};

fn text_color(ui: &egui::Ui) -> egui::Color32 {
    ui.visuals().text_color()
}

pub struct PlayerTabState {
    pub search: String,
    pub sort_by_title: bool,
    pub expanded: Vec<String>,
    pub selected: Option<usize>,
}

impl Default for PlayerTabState {
    fn default() -> Self {
        Self {
            search: String::new(),
            sort_by_title: false,
            expanded: Vec::new(),
            selected: None,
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
}

impl PlayerTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("MP3 플레이어");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("📂 폴더 열기").clicked() {
                    if let Ok(path) = std::path::Path::new(self.on_open_folder).canonicalize() {
                        let _ = open::that(path);
                    }
                }
                ui.label(
                    RichText::new(format!("{}곡", self.tracks.len()))
                        .color(crate::ui::common::accent()),
                );
            });
        });
        ui.separator();

        ui.horizontal(|ui| {
            ui.label("🔍");
            ui.text_edit_singleline(&mut self.state.search);
            if ui.selectable_label(self.state.sort_by_title, "제목순").clicked() {
                self.state.sort_by_title = true;
            }
            if ui.selectable_label(!self.state.sort_by_title, "최신순").clicked() {
                self.state.sort_by_title = false;
            }
        });
        ui.separator();

        egui::ScrollArea::vertical()
            .id_salt("player-list")
            .max_height(320.0)
            .show(ui, |ui| {
                if self.tracks.is_empty() {
                    ui.label("선택한 폴더에 음악 파일이 없습니다.");
                    return;
                }
                let mut items: Vec<(usize, &Track)> = self.tracks.iter().enumerate().collect();
                if self.state.sort_by_title {
                    items.sort_by(|a, b| a.1.title.cmp(&b.1.title));
                }
                for (index, track) in items {
                    let is_current = self.player.current_path() == track.path;
                    let label = RichText::new(&track.title).color(if is_current {
                        crate::ui::common::accent()
                    } else {
                        text_color(ui)
                    });
                    if ui
                        .selectable_label(is_current, label)
                        .on_hover_text(&track.path)
                        .clicked()
                    {
                        let _ = self.player.play_file(&track.path);
                        self.state.selected = Some(index);
                    }
                    ui.separator();
                }
            });

        ui.add_space(4.0);
        ui.separator();
        self.show_controls(ui);
        ui.add_space(4.0);
        self.show_tree(ui);
    }

    fn show_controls(&mut self, ui: &mut egui::Ui) {
        let position = self.player.position();
        let duration = self.player.duration();
        let mut seek = if duration.as_secs_f32() > 0.0 {
            position.as_secs_f32() / duration.as_secs_f32()
        } else {
            0.0
        };
        let mut seek_requested: Option<std::time::Duration> = None;

        ui.horizontal(|ui| {
            if ui.button("◀◀").clicked() {
                self.play_previous();
            }
            if ui.button(if self.player.is_playing() { "❙❙" } else { "▶" }).clicked() {
                self.player.toggle();
            }
            if ui.button("▶▶").clicked() {
                self.play_next();
            }
            if ui.button("■").clicked() {
                self.player.stop();
            }
            ui.label(format_time(position));
            if ui
                .add_sized(
                    [220.0, 20.0],
                    egui::Slider::new(&mut seek, 0.0..=1.0).show_value(false),
                )
                .drag_stopped()
            {
                seek_requested = Some(std::time::Duration::from_secs_f32(
                    (seek * duration.as_secs_f32()).max(0.0),
                ));
            }
            ui.label(format_time(duration));
            ui.separator();
            ui.label("🔈");
            let mut volume = self.player.volume();
            if ui
                .add_sized(
                    [110.0, 20.0],
                    egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false),
                )
                .changed()
            {
                self.player.set_volume(volume);
            }
        });

        if let Some(target) = seek_requested {
            self.player.seek(target);
        }

        ui.horizontal(|ui| {
            egui::ComboBox::from_label("재생 순서")
                .selected_text(match self.player.order_mode() {
                    OrderMode::Normal => "순서대로",
                    OrderMode::Shuffle => "셔플",
                })
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(
                            self.player.order_mode() == OrderMode::Normal,
                            "순서대로",
                        )
                        .clicked()
                    {
                        self.player.set_order_mode(OrderMode::Normal);
                    }
                    if ui
                        .selectable_label(
                            self.player.order_mode() == OrderMode::Shuffle,
                            "셔플",
                        )
                        .clicked()
                    {
                        self.player.set_order_mode(OrderMode::Shuffle);
                    }
                });

            egui::ComboBox::from_label("반복/종료 동작")
                .selected_text(match self.player.repeat_mode() {
                    RepeatMode::StopCurrent => "현재 곡만 재생 중지",
                    RepeatMode::RepeatOne => "현재 곡 반복",
                    RepeatMode::PlayThrough => "목록 끝까지 연속 재생",
                    RepeatMode::RepeatQueue => "다음 곡 무한 반복",
                })
                .show_ui(ui, |ui| {
                    let modes = [
                        (RepeatMode::StopCurrent, "현재 곡만 재생 중지"),
                        (RepeatMode::RepeatOne, "현재 곡 반복"),
                        (RepeatMode::PlayThrough, "목록 끝까지 연속 재생"),
                        (RepeatMode::RepeatQueue, "다음 곡 무한 반복"),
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
    }

    fn show_tree(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("폴더 구조").strong());
        egui::ScrollArea::vertical()
            .id_salt("folder-tree")
            .max_height(260.0)
            .show(ui, |ui| {
                render_node(ui, self.tree, self, 0);
            });
    }

    fn play_next(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let index = match self.queue.iter().position(|t| t.path == self.player.current_path()) {
            Some(i) => (i + 1) % self.queue.len(),
            None => 0,
        };
        let path = self.queue[index].path.clone();
        let _ = self.player.play_file(&path);
    }

    fn play_previous(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let index = match self.queue.iter().position(|t| t.path == self.player.current_path()) {
            Some(i) if i > 0 => i - 1,
            Some(_) => self.queue.len() - 1,
            None => 0,
        };
        let path = self.queue[index].path.clone();
        let _ = self.player.play_file(&path);
    }
}

fn render_node(ui: &mut egui::Ui, node: &FolderNode, view: &mut PlayerTabView, depth: usize) {
    let expanded = view.state.expanded.iter().any(|p| p == &node.path);
    let arrow = if expanded { "▾" } else { "▸" };

    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 14.0);
        if ui
            .selectable_label(false, RichText::new(format!("{arrow} {}", node.name)).strong())
            .clicked()
        {
            if expanded {
                view.state.expanded.retain(|p| p != &node.path);
            } else {
                view.state.expanded.push(node.path.clone());
            }
        }
        ui.label(
            RichText::new(format!("{}곡", node.count())).color(egui::Color32::GRAY),
        );
    });

    if !expanded {
        return;
    }

    for track in &node.tracks {
        let is_current = view.player.current_path() == track.path;
        let label = RichText::new(&track.title).color(if is_current {
            crate::ui::common::accent()
        } else {
            text_color(ui)
        });
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 14.0 + 18.0);
            if ui.selectable_label(is_current, label).clicked() {
                let _ = view.player.play_file(&track.path);
            }
        });
    }

    for child in &node.children {
        render_node(ui, child, view, depth + 1);
    }
}

/// Helper used by the app to rebuild the tree.
#[allow(dead_code)]
pub fn rebuild(root: &str, tracks: &[Track]) -> FolderNode {
    library::build_tree(root, tracks)
}
