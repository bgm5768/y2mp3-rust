//! Player tab: folder panel, song list and the playback bar.
//!
//! Layout
//! - left:   the folder tree (click a folder to open it, right click for the
//!           folder menu, drop songs on a folder to move them)
//! - centre: breadcrumb, folder actions, sub folder chips and the song list
//! - bottom: the playback bar (always visible)
//!
//! File system changes are not made here: the tab returns [`PlayerAction`]s
//! and the app carries them out, then reloads the library.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use egui::{
    pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense, Stroke,
    TextWrapMode, Ui,
};

use crate::folders;
use crate::library::{FolderNode, Track};
use crate::player::{format_time, OrderMode, Player, RepeatMode};
use crate::ui::common::{self, accent, muted, subtle};

const TRACK_ROW_HEIGHT: f32 = 48.0;

/// Lists that are not folders, shown above the folders.
pub const SCOPE_FAVORITES: &str = "::favorites";
pub const SCOPE_RECENT: &str = "::recent";
pub const SCOPE_MOST: &str = "::most";
/// How many songs the "recent" and "most played" lists show.
const SMART_LIST_LEN: usize = 50;

pub fn is_smart_scope(scope: &str) -> bool {
    scope.starts_with("::")
}

fn smart_title(scope: &str) -> &'static str {
    match scope {
        SCOPE_FAVORITES => "즐겨찾기",
        SCOPE_RECENT => "최근 들은 곡",
        SCOPE_MOST => "많이 들은 곡",
        _ => "전체 음악",
    }
}
const FOLDER_ROW_HEIGHT: f32 = 30.0;

/// Songs being dragged onto a folder.
#[derive(Clone)]
struct DraggedSongs(Vec<String>);

/// A dialog that is open on top of the tab.
#[derive(Clone)]
pub enum FolderDialog {
    NewFolder { parent: String, name: String },
    Rename { path: String, name: String },
    Move { paths: Vec<String>, target: Option<String> },
    Delete { path: String, songs: usize },
    Split { path: String, plan: Vec<(String, String)> },
    RenameTrack { path: String, name: String },
    DeleteTracks { paths: Vec<String> },
}

/// What the tab wants the app to do.
pub enum PlayerAction {
    Refresh,
    CreateFolder { parent: String, name: String },
    RenameFolder { path: String, name: String },
    DeleteFolder { path: String },
    MoveTracks { paths: Vec<String>, target: String },
    SplitByArtist { path: String, plan: Vec<(String, String)> },
    OpenFolder(String),
    RevealFile(String),
    RenameTrack { path: String, name: String },
    DeleteTracks { paths: Vec<String> },
    /// Files dropped from Explorer: copy them into the folder.
    ImportFiles { paths: Vec<PathBuf>, target: String },
}

pub struct PlayerTabState {
    pub search: String,
    pub sort_by_title: bool,
    pub expanded: Vec<String>,
    pub selected: Option<usize>,
    /// Last playback message (an error or what the auto DJ did).
    pub status: String,
    /// The play queue (built by the AI, or by playing a folder).
    pub queue: Vec<Track>,
    /// Let the assistant pick the next song when the queue runs out.
    pub auto_dj: bool,
    /// Folder shown in the list ("" = every song).
    pub scope: String,
    /// Songs ticked in the list (full paths).
    pub checked: BTreeSet<String>,
    /// Folder the queue was built from, with its song paths, so the bar can
    /// say "드라이브 · 6곡" while that queue is still in use.
    pub folder_queue: Option<(String, Vec<String>)>,
    pub dialog: Option<FolderDialog>,
    pub dialog_error: String,
    /// Put the cursor in the search box on the next frame (Ctrl+F).
    pub focus_search: bool,
    /// Songs already heard in shuffle mode (so shuffle doesn't repeat).
    pub shuffle_history: Vec<String>,
    /// Songs marked with ♥.
    pub favorites: BTreeSet<String>,
    /// How many times each song was played.
    pub play_counts: HashMap<String, u32>,
    /// Recently played songs, oldest first.
    pub recent: Vec<String>,
    /// Song lengths in seconds, when known.
    pub lengths: HashMap<String, f64>,
    /// Use the keyboard media keys.
    pub media_keys: bool,
    /// How many media keys the app got (0 = none).
    pub media_keys_active: usize,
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
            scope: String::new(),
            checked: BTreeSet::new(),
            folder_queue: None,
            dialog: None,
            dialog_error: String::new(),
            focus_search: false,
            shuffle_history: Vec::new(),
            favorites: BTreeSet::new(),
            play_counts: HashMap::new(),
            recent: Vec::new(),
            lengths: HashMap::new(),
            media_keys: true,
            media_keys_active: 0,
        }
    }
}

impl PlayerTabState {
    /// Drop songs that no longer exist from the queue and the selection.
    pub fn forget_paths(&mut self, gone: &[String]) {
        let is_gone = |p: &str| gone.iter().any(|g| folders::same_path(g, p));
        self.checked.retain(|p| !is_gone(p));
        self.favorites.retain(|p| !is_gone(p));
        self.play_counts.retain(|p, _| !is_gone(p));
        self.recent.retain(|p| !is_gone(p));
        self.queue.retain(|t| !is_gone(&t.path));
        if let Some((_, paths)) = &mut self.folder_queue {
            paths.retain(|p| !is_gone(p));
        }
    }

    pub fn is_favorite(&self, path: &str) -> bool {
        self.favorites.contains(path)
    }

    /// ♥ on / off. Returns the new value.
    pub fn toggle_favorite(&mut self, path: &str) -> bool {
        if self.favorites.remove(path) {
            false
        } else {
            self.favorites.insert(path.to_string());
            true
        }
    }

    /// Rewrite remembered paths after files or folders moved.
    pub fn remap_paths(&mut self, map: &dyn Fn(&str) -> String) {
        if !self.scope.is_empty() && !is_smart_scope(&self.scope) {
            self.scope = map(&self.scope);
        }
        self.expanded = self.expanded.iter().map(|p| map(p)).collect();
        self.checked = self.checked.iter().map(|p| map(p)).collect();
        self.favorites = self.favorites.iter().map(|p| map(p)).collect();
        self.play_counts = self
            .play_counts
            .iter()
            .map(|(p, n)| (map(p), *n))
            .collect();
        self.recent = self.recent.iter().map(|p| map(p)).collect();
        let old_lengths = std::mem::take(&mut self.lengths);
        self.lengths = old_lengths.into_iter().map(|(p, n)| (map(&p), n)).collect();
        for track in &mut self.queue {
            let new_path = map(&track.path);
            if new_path != track.path {
                track.id = crate::library::track_id(std::path::Path::new(&new_path));
                track.file_name = folders::base_name(&new_path);
                track.path = new_path;
            }
        }
        if let Some((_, paths)) = &mut self.folder_queue {
            for path in paths.iter_mut() {
                *path = map(path);
            }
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
    pub fn show(&mut self, ui: &mut Ui) -> Vec<PlayerAction> {
        let mut actions = Vec::new();

        // A folder that no longer exists (deleted, renamed elsewhere).
        if !self.state.scope.is_empty()
            && !is_smart_scope(&self.state.scope)
            && find_node(self.tree, &self.state.scope).is_none()
        {
            self.state.scope.clear();
        }
        // Forget ticks on songs that are gone.
        if !self.state.checked.is_empty() {
            let known: BTreeSet<&str> = self.tracks.iter().map(|t| t.path.as_str()).collect();
            self.state.checked.retain(|p| known.contains(p.as_str()));
        }

        egui::TopBottomPanel::bottom("player-bar")
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(common::surface())
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                    .stroke(Stroke::new(1.0_f32, common::line())),
            )
            .show_inside(ui, |ui| self.show_player_bar(ui));

        egui::SidePanel::left("folder-panel")
            .resizable(true)
            .default_width(232.0)
            .width_range(180.0..=340.0)
            .frame(
                egui::Frame::none()
                    .fill(common::surface())
                    .inner_margin(egui::Margin::symmetric(10.0, 12.0))
                    .stroke(Stroke::new(1.0_f32, common::line())),
            )
            .show_inside(ui, |ui| self.show_folder_panel(ui, &mut actions));

        egui::CentralPanel::default()
            .frame(egui::Frame::none().inner_margin(egui::Margin {
                left: 18.0,
                right: 14.0,
                top: 12.0,
                bottom: 6.0,
            }))
            .show_inside(ui, |ui| self.show_library(ui, &mut actions));

        self.show_drag_preview(ui.ctx());
        self.show_file_drop(ui.ctx(), &mut actions);
        self.show_dialog(ui.ctx(), &mut actions);
        actions
    }

    /// Songs or folders dragged in from Explorer are copied into the folder
    /// being looked at.
    fn show_file_drop(&mut self, ctx: &egui::Context, actions: &mut Vec<PlayerAction>) {
        let (hovering, dropped) = ctx.input(|i| {
            (
                !i.raw.hovered_files.is_empty(),
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect::<Vec<_>>(),
            )
        });
        let target = self.current_folder_path();
        if !dropped.is_empty() {
            actions.push(PlayerAction::ImportFiles {
                paths: dropped,
                target,
            });
            return;
        }
        if !hovering {
            return;
        }
        let screen = ctx.screen_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("file-drop"),
        ));
        painter.rect_filled(screen, 0.0, Color32::from_black_alpha(150));
        let card = Rect::from_center_size(screen.center(), vec2(380.0, 120.0));
        painter.rect_filled(card, 14.0, common::surface());
        painter.rect_stroke(card, 14.0, Stroke::new(2.0_f32, accent()));
        let name = if folders::same_path(&target, &self.tree.path) {
            "내 음악".to_string()
        } else {
            folders::base_name(&target)
        };
        painter.text(
            card.center() - vec2(0.0, 16.0),
            Align2::CENTER_CENTER,
            format!("'{name}' 폴더로 복사해요"),
            FontId::proportional(17.0),
            common::text_strong(),
        );
        painter.text(
            card.center() + vec2(0.0, 16.0),
            Align2::CENTER_CENTER,
            "원래 파일은 그대로 남아요",
            FontId::proportional(12.5),
            muted(),
        );
    }

    // ------------------------------------------------------------------
    // Folder panel
    // ------------------------------------------------------------------

    fn show_folder_panel(&mut self, ui: &mut Ui, actions: &mut Vec<PlayerAction>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("라이브러리").strong().size(15.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(RichText::new("⟳").size(14.0)).frame(false))
                    .on_hover_text("음악 폴더 다시 읽기")
                    .clicked()
                {
                    actions.push(PlayerAction::Refresh);
                }
                if ui
                    .add(egui::Button::new(RichText::new("＋ 새 폴더").size(12.5)))
                    .on_hover_text("지금 보고 있는 폴더 안에 새 폴더를 만들어요")
                    .clicked()
                {
                    let parent = self.current_folder_path();
                    self.open_new_folder(&parent);
                }
            });
        });
        ui.add_space(6.0);

        let tree = self.tree;
        egui::ScrollArea::vertical()
            .id_salt("folder-tree")
            .auto_shrink([false, false])
            .max_height((ui.available_height() - 36.0).max(80.0))
            .show(ui, |ui| {
                let total = tree.count();
                self.folder_row(ui, tree, 0, true, total, actions);
                let favorites = self.smart_count(SCOPE_FAVORITES);
                let recent = self.smart_count(SCOPE_RECENT);
                let most = self.smart_count(SCOPE_MOST);
                self.smart_row(ui, SCOPE_FAVORITES, "♥", favorites);
                self.smart_row(ui, SCOPE_RECENT, "🕘", recent);
                self.smart_row(ui, SCOPE_MOST, "🔥", most);
                ui.add_space(4.0);
                if tree.children.is_empty() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("아직 폴더가 없어요.\n＋ 새 폴더로 곡을 나눠 보세요.")
                            .small()
                            .color(muted()),
                    );
                } else {
                    ui.label(RichText::new("폴더").small().color(muted()));
                    ui.add_space(2.0);
                    for child in &tree.children {
                        self.folder_branch(ui, child, 0, actions);
                    }
                }
            });

        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            let root = self.on_open_folder.to_string();
            let response = ui.add(
                egui::Label::new(RichText::new(format!("📂 {root}")).small().color(muted()))
                    .truncate()
                    .sense(Sense::click()),
            );
            if response.clicked() {
                actions.push(PlayerAction::OpenFolder(root.clone()));
            }
            response.on_hover_text("탐색기에서 음악 폴더 열기");
        });
    }

    fn smart_count(&self, scope: &str) -> usize {
        tracks_for_scope(self.tracks, self.state, scope).len()
    }

    /// One of the lists above the folders (♥, recent, most played).
    fn smart_row(&mut self, ui: &mut Ui, scope: &str, icon: &str, count: usize) {
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(vec2(width, FOLDER_ROW_HEIGHT), Sense::click());
        let active = self.state.scope == scope;
        // Songs dropped on ♥ become favorites.
        let accepts_drop = scope == SCOPE_FAVORITES;
        let hovering_drop =
            accepts_drop && response.dnd_hover_payload::<DraggedSongs>().is_some();
        if accepts_drop {
            if let Some(payload) = response.dnd_release_payload::<DraggedSongs>() {
                for path in payload.0.iter() {
                    self.state.favorites.insert(path.clone());
                }
                self.state.status = format!("{}곡을 즐겨찾기에 넣었어요.", payload.0.len());
            }
        }
        let bg = if hovering_drop {
            Some(common::accent_soft())
        } else if active {
            Some(common::selected_fill())
        } else if response.hovered() {
            Some(common::hover_fill())
        } else {
            None
        };
        if let Some(bg) = bg {
            ui.painter().rect_filled(rect, 7.0, bg);
        }
        if hovering_drop {
            ui.painter().rect_stroke(rect, 7.0, Stroke::new(1.0_f32, accent()));
        }
        let icon_color = if scope == SCOPE_FAVORITES {
            common::err_color()
        } else if active {
            accent()
        } else {
            subtle()
        };
        ui.painter().text(
            pos2(rect.left() + 30.0, rect.center().y),
            Align2::CENTER_CENTER,
            icon,
            FontId::proportional(13.0),
            icon_color,
        );
        let mut name = RichText::new(smart_title(scope)).size(13.5);
        if active {
            name = name.strong().color(common::text_strong());
        }
        let galley = egui::WidgetText::from(name).into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            (width - 90.0).max(20.0),
            egui::TextStyle::Body,
        );
        let text_color = ui.visuals().text_color();
        ui.painter().galley(
            pos2(rect.left() + 44.0, rect.center().y - galley.size().y / 2.0),
            galley,
            text_color,
        );
        ui.painter().text(
            pos2(rect.right() - 8.0, rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{count}"),
            FontId::proportional(11.5),
            muted(),
        );
        if response.clicked() {
            self.state.scope = scope.to_string();
        }
        if response.double_clicked() {
            self.play_folder(scope);
        }
        let hint = match scope {
            SCOPE_FAVORITES => "♥를 누른 곡 (곡을 끌어다 놓아도 돼요)",
            SCOPE_RECENT => "최근에 들은 곡, 최신순",
            _ => "많이 들은 곡, 많이 들은 순",
        };
        response.on_hover_text(hint);
    }

    fn folder_branch(
        &mut self,
        ui: &mut Ui,
        node: &FolderNode,
        depth: usize,
        actions: &mut Vec<PlayerAction>,
    ) {
        let count = node.count();
        self.folder_row(ui, node, depth, false, count, actions);
        if self.is_expanded(&node.path) {
            for child in &node.children {
                self.folder_branch(ui, child, depth + 1, actions);
            }
        }
    }

    fn folder_row(
        &mut self,
        ui: &mut Ui,
        node: &FolderNode,
        depth: usize,
        is_root: bool,
        count: usize,
        actions: &mut Vec<PlayerAction>,
    ) {
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(vec2(width, FOLDER_ROW_HEIGHT), Sense::click());
        let scope_path = if is_root { String::new() } else { node.path.clone() };
        let active = if is_root {
            self.state.scope.is_empty()
        } else {
            folders::same_path(&self.state.scope, &node.path)
        };
        let playing_here = !is_root
            && !self.player.current_path().is_empty()
            && folders::is_inside(self.player.current_path(), &node.path);

        // Dropping songs on a folder moves them there.
        let hovering_drop = response.dnd_hover_payload::<DraggedSongs>().is_some();
        if let Some(payload) = response.dnd_release_payload::<DraggedSongs>() {
            actions.push(PlayerAction::MoveTracks {
                paths: payload.0.clone(),
                target: node.path.clone(),
            });
        }

        let bg = if hovering_drop {
            Some(common::accent_soft())
        } else if active {
            Some(common::selected_fill())
        } else if response.hovered() {
            Some(common::hover_fill())
        } else {
            None
        };
        if let Some(bg) = bg {
            ui.painter().rect_filled(rect, 7.0, bg);
        }
        if hovering_drop {
            ui.painter().rect_stroke(rect, 7.0, Stroke::new(1.0_f32, accent()));
        }

        let indent = 4.0 + depth as f32 * 14.0;
        let has_children = !node.children.is_empty();
        let toggle_rect = Rect::from_min_size(
            pos2(rect.left() + indent, rect.top()),
            vec2(16.0, rect.height()),
        );
        if !is_root && has_children {
            let open = self.is_expanded(&node.path);
            draw_chevron(ui.painter(), toggle_rect.center(), open, muted());
        }

        let icon_x = toggle_rect.right() + 2.0;
        let icon = if is_root { "♫" } else { "📁" };
        let icon_color = if active { accent() } else { subtle() };
        ui.painter().text(
            pos2(icon_x + 8.0, rect.center().y),
            Align2::CENTER_CENTER,
            icon,
            FontId::proportional(13.0),
            icon_color,
        );

        let count_galley = egui::WidgetText::from(
            RichText::new(format!("{count}")).size(11.5).color(muted()),
        )
        .into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
        let count_pos = pos2(
            rect.right() - 8.0 - count_galley.size().x,
            rect.center().y - count_galley.size().y / 2.0,
        );

        let name_left = icon_x + 22.0;
        let name_width = (count_pos.x - name_left - 12.0).max(10.0);
        let name = if is_root { "전체 음악".to_string() } else { node.name.clone() };
        let mut name_text = RichText::new(name).size(13.5);
        if active {
            name_text = name_text.strong().color(common::text_strong());
        }
        let name_galley = egui::WidgetText::from(name_text).into_galley(
            ui,
            Some(TextWrapMode::Truncate),
            name_width,
            egui::TextStyle::Body,
        );
        let text_color = ui.visuals().text_color();
        ui.painter().galley(
            pos2(name_left, rect.center().y - name_galley.size().y / 2.0),
            name_galley,
            text_color,
        );
        if playing_here {
            ui.painter()
                .circle_filled(pos2(count_pos.x - 8.0, rect.center().y), 2.5, accent());
        }
        ui.painter().galley(count_pos, count_galley, muted());

        // Clicking the chevron opens / closes, anywhere else opens the folder.
        let toggle = ui.interact(toggle_rect, response.id.with("toggle"), Sense::click());
        if !is_root && has_children && toggle.clicked() {
            self.toggle_expanded(&node.path);
        } else if response.clicked() || (toggle.clicked() && (is_root || !has_children)) {
            self.state.scope = scope_path.clone();
            if !is_root && has_children && !self.is_expanded(&node.path) {
                self.state.expanded.push(node.path.clone());
            }
        }
        if response.double_clicked() {
            self.play_folder(&scope_path);
        }

        let hover = if is_root {
            self.on_open_folder.to_string()
        } else {
            node.path.clone()
        };
        let response = response.on_hover_text(hover);
        response.context_menu(|ui| {
            self.folder_menu(ui, &scope_path, is_root, actions);
        });
    }

    /// The folder menu (right click on a folder, or the "폴더 관리" button).
    fn folder_menu(
        &mut self,
        ui: &mut Ui,
        scope: &str,
        is_root: bool,
        actions: &mut Vec<PlayerAction>,
    ) {
        let folder_path = if is_root {
            self.tree.path.clone()
        } else {
            scope.to_string()
        };
        if ui.button("▶  이 폴더 재생").clicked() {
            self.play_folder(scope);
            ui.close_menu();
        }
        if ui.button("＋  새 하위 폴더").clicked() {
            self.open_new_folder(&folder_path);
            ui.close_menu();
        }
        if ui
            .button("👤  가수별로 나누기")
            .on_hover_text("이 폴더 바로 안의 곡을 가수 이름 폴더로 옮겨요")
            .clicked()
        {
            let plan = folders::plan_split_by_artist(&folder_path, self.tracks);
            self.state.dialog_error.clear();
            self.state.dialog = Some(FolderDialog::Split {
                path: folder_path.clone(),
                plan,
            });
            ui.close_menu();
        }
        if !is_root && ui.button("✏  이름 바꾸기").clicked() {
            self.state.dialog_error.clear();
            self.state.dialog = Some(FolderDialog::Rename {
                path: folder_path.clone(),
                name: folders::base_name(&folder_path),
            });
            ui.close_menu();
        }
        if ui.button("📂  탐색기에서 열기").clicked() {
            actions.push(PlayerAction::OpenFolder(folder_path.clone()));
            ui.close_menu();
        }
        if !is_root {
            ui.separator();
            if ui
                .button(RichText::new("🗑  폴더 지우기").color(common::err_color()))
                .clicked()
            {
                let songs = self
                    .tracks
                    .iter()
                    .filter(|t| folders::is_inside(&t.path, &folder_path))
                    .count();
                self.state.dialog_error.clear();
                self.state.dialog = Some(FolderDialog::Delete {
                    path: folder_path.clone(),
                    songs,
                });
                ui.close_menu();
            }
        }
    }

    // ------------------------------------------------------------------
    // Song list
    // ------------------------------------------------------------------

    fn show_library(&mut self, ui: &mut Ui, actions: &mut Vec<PlayerAction>) {
        let scope = self.state.scope.clone();
        let smart = is_smart_scope(&scope);
        let tree = self.tree;
        let tracks = self.tracks;
        let node = if scope.is_empty() || smart {
            tree
        } else {
            find_node(tree, &scope).unwrap_or(tree)
        };
        let all_in_scope: Vec<&Track> = tracks_for_scope(tracks, self.state, &scope);
        let visible = self.visible_tracks(&all_in_scope, &scope);

        // ---- breadcrumb ------------------------------------------------
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui
                .add(
                    egui::Label::new(RichText::new("내 음악").small().color(muted()))
                        .sense(Sense::click()),
                )
                .clicked()
            {
                self.state.scope.clear();
            }
            if smart {
                ui.label(RichText::new("›").small().color(muted()));
                ui.label(RichText::new(smart_title(&scope)).small().color(muted()));
            } else if !scope.is_empty() {
                let relative = folders::relative_to(&tree.path, &scope);
                let mut acc = tree.path.trim_end_matches('\\').to_string();
                for part in relative.split('\\').filter(|p| !p.is_empty()) {
                    acc = format!("{acc}\\{part}");
                    ui.label(RichText::new("›").small().color(muted()));
                    let target = acc.clone();
                    if ui
                        .add(
                            egui::Label::new(RichText::new(part).small().color(muted()))
                                .sense(Sense::click()),
                        )
                        .clicked()
                    {
                        self.state.scope = target;
                    }
                }
            }
        });

        // ---- title + actions -------------------------------------------
        ui.horizontal(|ui| {
            let title = if scope.is_empty() || smart {
                smart_title(&scope).to_string()
            } else {
                node.name.clone()
            };
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(22.0)
                        .strong()
                        .color(common::text_strong()),
                );
                let folders_count = if smart { 0 } else { node.children.len() };
                let mut summary = format!("{}곡", all_in_scope.len());
                let total: f64 = all_in_scope
                    .iter()
                    .filter_map(|t| self.state.lengths.get(&t.path))
                    .sum();
                if total > 0.0 {
                    summary.push_str(&format!(" · {}", crate::song_lengths::total_label(total)));
                }
                if folders_count > 0 {
                    summary.push_str(&format!(" · 폴더 {folders_count}개"));
                }
                ui.label(RichText::new(summary).small().color(muted()));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !smart {
                    let manage = ui.menu_button(RichText::new("⋯ 폴더 관리"), |ui| {
                        let is_root = scope.is_empty();
                        self.folder_menu(ui, &scope, is_root, actions);
                    });
                    manage
                        .response
                        .on_hover_text("새 폴더, 이름 바꾸기, 가수별 나누기, 지우기");
                }
                let label = if scope.is_empty() {
                    "▶  전체 재생"
                } else if smart {
                    "▶  재생"
                } else {
                    "▶  이 폴더 재생"
                };
                let play = ui.add_enabled(
                    !all_in_scope.is_empty(),
                    egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
                        .fill(accent())
                        .min_size(vec2(0.0, 30.0)),
                );
                if play.clicked() {
                    self.play_folder(&scope);
                }
            });
        });

        // ---- sub folder chips ------------------------------------------
        if !smart && !node.children.is_empty() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for child in &node.children {
                    let text = RichText::new(format!("📁 {}  {}", child.name, child.count()))
                        .size(12.5);
                    let chip = ui.add(
                        egui::Button::new(text)
                            .fill(common::surface())
                            .stroke(Stroke::new(1.0_f32, common::line()))
                            .rounding(14.0),
                    );
                    if chip.dnd_hover_payload::<DraggedSongs>().is_some() {
                        ui.painter()
                            .rect_stroke(chip.rect, 14.0, Stroke::new(1.5_f32, accent()));
                    }
                    if let Some(payload) = chip.dnd_release_payload::<DraggedSongs>() {
                        actions.push(PlayerAction::MoveTracks {
                            paths: payload.0.clone(),
                            target: child.path.clone(),
                        });
                    }
                    if chip.clicked() {
                        self.state.scope = child.path.clone();
                    }
                }
            });
        }

        ui.add_space(8.0);

        // ---- search + sort ---------------------------------------------
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 190.0).clamp(120.0, 420.0);
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.state.search)
                    .hint_text("🔍  제목, 가수, 파일명 검색  (Ctrl+F)")
                    .desired_width(width)
                    .margin(vec2(10.0, 6.0)),
            );
            if self.state.focus_search {
                self.state.focus_search = false;
                search.request_focus();
            }
            if search.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.state.search.clear();
                search.surrender_focus();
            }
            let own_order = scope == SCOPE_RECENT || scope == SCOPE_MOST;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if own_order {
                    return;
                }
                if ui
                    .selectable_label(!self.state.sort_by_title, "최신순")
                    .clicked()
                {
                    self.state.sort_by_title = false;
                }
                if ui
                    .selectable_label(self.state.sort_by_title, "제목순")
                    .clicked()
                {
                    self.state.sort_by_title = true;
                }
            });
        });

        // ---- selection bar ---------------------------------------------
        let checked_visible = visible
            .iter()
            .filter(|t| self.state.checked.contains(&t.path))
            .count();
        ui.add_space(6.0);
        egui::Frame::none()
            .fill(if self.state.checked.is_empty() {
                Color32::TRANSPARENT
            } else {
                common::accent_soft()
            })
            .rounding(8.0)
            .inner_margin(egui::Margin::symmetric(8.0, 4.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let mut all_box = !visible.is_empty() && checked_visible == visible.len();
                    if ui
                        .checkbox(&mut all_box, "")
                        .on_hover_text("보이는 곡 모두 선택")
                        .changed()
                    {
                        for t in &visible {
                            if all_box {
                                self.state.checked.insert(t.path.clone());
                            } else {
                                self.state.checked.remove(&t.path);
                            }
                        }
                    }
                    if self.state.checked.is_empty() {
                        ui.label(
                            RichText::new(
                                "곡을 골라 폴더로 옮기거나, 끌어서 왼쪽 폴더에 놓으세요",
                            )
                            .small()
                            .color(muted()),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!("{}곡 선택됨", self.state.checked.len()))
                                .strong(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("선택 해제").clicked() {
                                self.state.checked.clear();
                            }
                            if ui
                                .button(RichText::new("🗑 지우기").color(common::err_color()))
                                .on_hover_text("고른 곡을 휴지통으로 보내요")
                                .clicked()
                            {
                                let paths = self.state.checked.iter().cloned().collect();
                                self.state.dialog_error.clear();
                                self.state.dialog = Some(FolderDialog::DeleteTracks { paths });
                            }
                            let all_favorite = self
                                .state
                                .checked
                                .iter()
                                .all(|p| self.state.favorites.contains(p));
                            let heart = if all_favorite { "♡ 즐겨찾기 빼기" } else { "♥ 즐겨찾기" };
                            if ui.button(heart).clicked() {
                                let checked: Vec<String> =
                                    self.state.checked.iter().cloned().collect();
                                for path in &checked {
                                    if all_favorite {
                                        self.state.favorites.remove(path);
                                    } else {
                                        self.state.favorites.insert(path.clone());
                                    }
                                }
                                self.state.status = if all_favorite {
                                    format!("{}곡을 즐겨찾기에서 뺐어요.", checked.len())
                                } else {
                                    format!("{}곡을 즐겨찾기에 넣었어요.", checked.len())
                                };
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("📁 폴더로 옮기기").color(Color32::WHITE),
                                    )
                                    .fill(accent()),
                                )
                                .clicked()
                            {
                                let paths = self.state.checked.iter().cloned().collect();
                                self.open_move(paths);
                            }
                        });
                    }
                });
            });
        ui.add_space(4.0);

        // ---- list --------------------------------------------------------
        if visible.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| {
                let (title, hint) = if !self.state.search.trim().is_empty() {
                    ("검색 결과가 없어요", "다른 검색어를 써 보세요.")
                } else if tracks.is_empty() {
                    (
                        "아직 음악이 없어요",
                        "다운로더나 AI 대화로 받거나, 탐색기에서 곡을 끌어다 놓으세요.",
                    )
                } else if scope == SCOPE_FAVORITES {
                    ("즐겨찾기가 비어 있어요", "곡 옆의 ♡를 누르면 여기 모여요.")
                } else if smart {
                    ("아직 들은 곡이 없어요", "곡을 들으면 여기 쌓여요.")
                } else {
                    (
                        "이 폴더는 비어 있어요",
                        "곡을 끌어다 놓거나 \"폴더로 옮기기\"를 써 보세요.",
                    )
                };
                ui.label(RichText::new("♫").size(34.0).color(muted()));
                ui.label(RichText::new(title).strong().size(15.0));
                ui.label(RichText::new(hint).small().color(muted()));
            });
            return;
        }

        let rows: Vec<Track> = visible.iter().map(|t| (*t).clone()).collect();
        let mut play: Option<usize> = None;
        egui::ScrollArea::vertical()
            .id_salt("song-list")
            .auto_shrink([false, false])
            .show_rows(ui, TRACK_ROW_HEIGHT, rows.len(), |ui, range| {
                for index in range {
                    if let Some(i) = self.track_row(ui, index, &rows[index], &scope, actions) {
                        play = Some(i);
                    }
                }
            });
        if let Some(index) = play {
            self.play_from_list(&rows, index, &scope);
        }
    }

    /// Songs of the current folder after search and sort.
    fn visible_tracks<'t>(&self, in_scope: &[&'t Track], scope: &str) -> Vec<&'t Track> {
        let query = self.state.search.trim().to_lowercase();
        let mut list: Vec<&Track> = in_scope
            .iter()
            .copied()
            .filter(|t| {
                query.is_empty()
                    || [&t.title, &t.file_name, &t.artist, &t.album, &t.path]
                        .iter()
                        .any(|v| v.to_lowercase().contains(&query))
            })
            .collect();
        if scope == SCOPE_RECENT || scope == SCOPE_MOST {
            // These lists keep their own order.
        } else if self.state.sort_by_title {
            list.sort_by_key(|t| display_title(t).to_lowercase());
        } else {
            list.sort_by(|a, b| {
                b.modified_at
                    .cmp(&a.modified_at)
                    .then_with(|| display_title(a).cmp(&display_title(b)))
            });
        }
        list
    }

    /// One song row. Returns the row index when the song should play.
    fn track_row(
        &mut self,
        ui: &mut Ui,
        index: usize,
        track: &Track,
        scope: &str,
        actions: &mut Vec<PlayerAction>,
    ) -> Option<usize> {
        let mut play = None;
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(vec2(width, TRACK_ROW_HEIGHT), Sense::click_and_drag());
        let is_current = self.player.current_path() == track.path;
        let checked = self.state.checked.contains(&track.path);

        // Dragging a ticked song drags every ticked song.
        if response.drag_started() || response.dragged() {
            let paths = if checked {
                self.state.checked.iter().cloned().collect()
            } else {
                vec![track.path.clone()]
            };
            response.dnd_set_drag_payload(DraggedSongs(paths));
        }

        if is_current {
            ui.painter().rect_filled(rect, 8.0, common::selected_fill());
        } else if checked {
            ui.painter().rect_filled(rect, 8.0, common::accent_soft());
        } else if response.hovered() {
            ui.painter().rect_filled(rect, 8.0, common::hover_fill());
        }

        // Tick box.
        let check_rect = Rect::from_center_size(
            pos2(rect.left() + 18.0, rect.center().y),
            vec2(26.0, 26.0),
        );
        let check = ui.interact(check_rect, response.id.with("check"), Sense::click());
        draw_checkbox(ui.painter(), check_rect.center(), checked, check.hovered());
        if check.clicked() {
            if checked {
                self.state.checked.remove(&track.path);
            } else {
                self.state.checked.insert(track.path.clone());
            }
        }

        // Number, or a playing marker.
        let number_center = pos2(rect.left() + 50.0, rect.center().y);
        if is_current {
            let time = ui.input(|i| i.time);
            draw_equalizer(ui.painter(), number_center, self.player.is_playing(), time);
        } else if response.hovered() {
            draw_play_icon(ui.painter(), number_center, 6.0, common::text_strong());
        } else {
            ui.painter().text(
                number_center,
                Align2::CENTER_CENTER,
                format!("{}", index + 1),
                FontId::proportional(12.0),
                muted(),
            );
        }

        // Letter tile.
        let tile = Rect::from_center_size(
            pos2(rect.left() + 88.0, rect.center().y),
            vec2(34.0, 34.0),
        );
        ui.painter().rect_filled(tile, 7.0, tile_color(&track.path));
        let initial = display_title(track)
            .chars()
            .next()
            .unwrap_or('♪')
            .to_uppercase()
            .to_string();
        ui.painter().text(
            tile.center(),
            Align2::CENTER_CENTER,
            initial,
            FontId::proportional(14.0),
            Color32::from_white_alpha(230),
        );

        // Right side: format badge and the more button.
        let more_rect = Rect::from_center_size(
            pos2(rect.right() - 18.0, rect.center().y),
            vec2(28.0, 28.0),
        );
        let ext_galley = egui::WidgetText::from(
            RichText::new(track.ext.to_uppercase()).size(10.5).color(muted()),
        )
        .into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Small);
        let ext_pos = pos2(
            more_rect.left() - 10.0 - ext_galley.size().x,
            rect.center().y - ext_galley.size().y / 2.0,
        );
        ui.painter().galley(ext_pos, ext_galley, muted());

        // Length, then the heart.
        let mut left_edge = ext_pos.x;
        if let Some(secs) = self.state.lengths.get(&track.path) {
            let text = format_time(std::time::Duration::from_secs_f64(*secs));
            let galley = egui::WidgetText::from(RichText::new(text).size(12.0).color(muted()))
                .into_galley(ui, Some(TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Small);
            let pos = pos2(
                left_edge - 14.0 - galley.size().x,
                rect.center().y - galley.size().y / 2.0,
            );
            left_edge = pos.x;
            ui.painter().galley(pos, galley, muted());
        }
        let favorite = self.state.is_favorite(&track.path);
        let heart_rect = Rect::from_center_size(
            pos2(left_edge - 20.0, rect.center().y),
            vec2(26.0, 26.0),
        );
        let heart = ui.interact(heart_rect, response.id.with("heart"), Sense::click());
        if favorite || response.hovered() || heart.hovered() {
            let color = if favorite {
                common::err_color()
            } else if heart.hovered() {
                common::text_strong()
            } else {
                muted()
            };
            ui.painter().text(
                heart_rect.center(),
                Align2::CENTER_CENTER,
                if favorite { "♥" } else { "♡" },
                FontId::proportional(15.0),
                color,
            );
        }
        if heart.clicked() {
            self.state.toggle_favorite(&track.path);
        }
        let heart = heart.on_hover_text(if favorite {
            "즐겨찾기에서 빼기"
        } else {
            "즐겨찾기에 넣기"
        });
        let ext_pos = pos2(heart.rect.left() - 2.0, ext_pos.y);

        // Title and the second line.
        let text_left = tile.right() + 12.0;
        let text_width = (ext_pos.x - text_left - 12.0).max(40.0);
        let title_color = if is_current { accent() } else { common::text_strong() };
        let title_galley = egui::WidgetText::from(
            RichText::new(display_title(track)).size(14.0).color(title_color),
        )
        .into_galley(ui, Some(TextWrapMode::Truncate), text_width, egui::TextStyle::Body);

        let parent = folders::parent_dir(&track.path);
        let folder = folders::relative_to(&self.tree.path, &parent);
        let mut meta = Vec::new();
        if !track.artist.is_empty() {
            meta.push(track.artist.clone());
        }
        // Name the folder when it is not the one being looked at.
        let in_this_folder = if scope.is_empty() {
            folder.is_empty()
        } else {
            folders::same_path(&parent, scope)
        };
        if !folder.is_empty() && !in_this_folder {
            meta.push(format!("📁 {}", folder.replace('\\', " › ")));
        }
        if scope == SCOPE_MOST {
            if let Some(n) = self.state.play_counts.get(&track.path) {
                meta.push(format!("{n}번 들음"));
            }
        }
        if meta.is_empty() {
            meta.push(track.file_name.clone());
        }
        let meta_galley = egui::WidgetText::from(
            RichText::new(meta.join("  ·  ")).size(11.5).color(muted()),
        )
        .into_galley(ui, Some(TextWrapMode::Truncate), text_width, egui::TextStyle::Small);
        let title_h = title_galley.size().y;
        let block = title_h + 2.0 + meta_galley.size().y;
        let top = rect.center().y - block / 2.0;
        ui.painter().galley(pos2(text_left, top), title_galley, title_color);
        ui.painter()
            .galley(pos2(text_left, top + title_h + 2.0), meta_galley, muted());

        // More menu.
        let mut more_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(more_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        more_ui.menu_button(RichText::new("⋯").size(16.0).color(muted()), |ui| {
            self.track_menu(ui, track, index, &mut play, actions);
        });

        if response.clicked() {
            play = Some(index);
        }
        let response = response.on_hover_text(&track.path);
        response.context_menu(|ui| {
            self.track_menu(ui, track, index, &mut play, actions);
        });
        play
    }

    fn track_menu(
        &mut self,
        ui: &mut Ui,
        track: &Track,
        index: usize,
        play: &mut Option<usize>,
        actions: &mut Vec<PlayerAction>,
    ) {
        if ui.button("▶  재생").clicked() {
            *play = Some(index);
            ui.close_menu();
        }
        if ui.button("➕  재생 목록 끝에 추가").clicked() {
            if self.state.queue.is_empty() {
                self.state.queue = self.queue.clone();
            }
            self.state.queue.push(track.clone());
            self.state.folder_queue = None;
            self.state.status = format!("재생 목록에 추가했어요: {}", display_title(track));
            ui.close_menu();
        }
        let favorite = self.state.is_favorite(&track.path);
        if ui
            .button(if favorite { "♡  즐겨찾기에서 빼기" } else { "♥  즐겨찾기에 넣기" })
            .clicked()
        {
            self.state.toggle_favorite(&track.path);
            ui.close_menu();
        }
        if ui.button("📁  폴더로 옮기기").clicked() {
            let paths = if self.state.checked.contains(&track.path) {
                self.state.checked.iter().cloned().collect()
            } else {
                vec![track.path.clone()]
            };
            self.open_move(paths);
            ui.close_menu();
        }
        if ui.button("✏  이름 바꾸기").clicked() {
            self.state.dialog_error.clear();
            let stem = std::path::Path::new(&track.file_name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| track.file_name.clone());
            self.state.dialog = Some(FolderDialog::RenameTrack {
                path: track.path.clone(),
                name: stem,
            });
            ui.close_menu();
        }
        if ui.button("📂  탐색기에서 보기").clicked() {
            actions.push(PlayerAction::RevealFile(track.path.clone()));
            ui.close_menu();
        }
        ui.separator();
        if ui
            .button(RichText::new("🗑  휴지통으로 보내기").color(common::err_color()))
            .clicked()
        {
            let paths = if self.state.checked.contains(&track.path) {
                self.state.checked.iter().cloned().collect()
            } else {
                vec![track.path.clone()]
            };
            self.state.dialog_error.clear();
            self.state.dialog = Some(FolderDialog::DeleteTracks { paths });
            ui.close_menu();
        }
    }

    // ------------------------------------------------------------------
    // Player bar
    // ------------------------------------------------------------------

    fn show_player_bar(&mut self, ui: &mut Ui) {
        if !self.state.status.is_empty() {
            let error =
                self.state.status.contains("없습니다") || self.state.status.contains("실패");
            let color = if error { common::err_color() } else { muted() };
            ui.add(
                egui::Label::new(RichText::new(&self.state.status).small().color(color))
                    .truncate(),
            );
            ui.add_space(2.0);
        }

        let height = 62.0;
        ui.horizontal(|ui| {
            let total = ui.available_width();
            let spacing = ui.spacing().item_spacing.x * 2.0;
            let left_w = (total * 0.3).clamp(170.0, 320.0);
            let right_w = (total * 0.27).clamp(170.0, 300.0);
            let mid_w = (total - left_w - right_w - spacing).max(160.0);

            ui.allocate_ui_with_layout(
                vec2(left_w, height),
                Layout::left_to_right(Align::Center),
                |ui| self.now_playing(ui),
            );
            ui.allocate_ui_with_layout(
                vec2(mid_w, height),
                Layout::top_down(Align::Center),
                |ui| self.transport(ui, mid_w),
            );
            ui.allocate_ui_with_layout(
                vec2(right_w, height),
                Layout::right_to_left(Align::Center),
                |ui| self.modes(ui),
            );
        });
    }

    fn now_playing(&mut self, ui: &mut Ui) {
        let current_path = self.player.current_path().to_string();
        let size = vec2(48.0, 48.0);
        if current_path.is_empty() {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.painter().rect_filled(rect, 8.0, common::hover_fill());
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "♪",
                FontId::proportional(18.0),
                muted(),
            );
            ui.vertical(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("재생 중인 곡 없음").color(muted()));
                ui.label(RichText::new("곡을 눌러 재생하세요").small().color(muted()));
            });
            return;
        }
        let streaming = self.player.is_stream();
        let track = self.tracks.iter().find(|t| t.path == current_path).cloned();
        let title = if streaming {
            self.player.display_title()
        } else {
            track
                .as_ref()
                .map(display_title)
                .unwrap_or_else(|| folders::base_name(&current_path))
        };
        let second = if streaming {
            let skipped = self.player.skipped_ads();
            if skipped > 0 {
                format!("YouTube 스트리밍 · 광고 {skipped}구간 스킵")
            } else {
                "YouTube 스트리밍 · 광고 없음".to_string()
            }
        } else {
            let artist = track.as_ref().map(|t| t.artist.clone()).unwrap_or_default();
            if artist.is_empty() {
                let folder = folders::relative_to(
                    &self.tree.path,
                    &folders::parent_dir(&current_path),
                );
                if folder.is_empty() {
                    "내 음악".to_string()
                } else {
                    folder.replace('\\', " › ")
                }
            } else {
                artist
            }
        };

        if !self.draw_thumbnail(ui, &current_path, size) {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.painter().rect_filled(rect, 8.0, tile_color(&current_path));
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "♪",
                FontId::proportional(20.0),
                Color32::WHITE,
            );
        }
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if !streaming && track.is_some() {
                    let favorite = self.state.is_favorite(&current_path);
                    let heart = RichText::new(if favorite { "♥" } else { "♡" })
                        .size(15.0)
                        .color(if favorite { common::err_color() } else { muted() });
                    if ui
                        .add(egui::Button::new(heart).frame(false))
                        .on_hover_text(if favorite {
                            "즐겨찾기에서 빼기"
                        } else {
                            "즐겨찾기에 넣기"
                        })
                        .clicked()
                    {
                        self.state.toggle_favorite(&current_path);
                    }
                }
                ui.add(
                    egui::Label::new(RichText::new(title).strong().color(common::text_strong()))
                        .truncate(),
                );
            });
            let color = if streaming { accent() } else { muted() };
            ui.add(egui::Label::new(RichText::new(second).small().color(color)).truncate());
        });
    }

    /// Draws the thumbnail of `path` when one is known.
    fn draw_thumbnail(&mut self, ui: &mut Ui, path: &str, size: egui::Vec2) -> bool {
        if let Some(map) = self.thumbnail_textures.as_ref() {
            if let Some(tex) = map.get(path) {
                ui.add(egui::Image::new(tex).fit_to_exact_size(size).rounding(8.0));
                return true;
            }
        }
        let Some(bytes) = self.thumbnail_bytes.and_then(|map| map.get(path)) else {
            return false;
        };
        let Ok(img) = image::load_from_memory(bytes) else {
            return false;
        };
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let color_img = egui::ColorImage::from_rgba_unmultiplied(
            [w as usize, h as usize],
            rgba.as_flat_samples().as_slice(),
        );
        let tex = ui.ctx().load_texture(
            format!("thumb-{path}"),
            color_img,
            egui::TextureOptions::LINEAR,
        );
        if let Some(map) = self.thumbnail_textures.as_mut() {
            map.insert(path.to_string(), tex.clone());
        }
        ui.add(egui::Image::new(&tex).fit_to_exact_size(size).rounding(8.0));
        true
    }

    fn transport(&mut self, ui: &mut Ui, width: f32) {
        let position = self.player.position();
        let duration = self.player.duration();
        let streaming = self.player.is_stream();

        let buttons_w = 32.0 + 40.0 + 32.0 + 28.0 + 3.0 * 12.0;
        ui.allocate_ui_with_layout(
            vec2(buttons_w, 40.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if round_button(ui, 32.0, Glyph::Previous, false)
                    .on_hover_text("이전 곡")
                    .clicked()
                {
                    self.play_previous();
                }
                let playing = self.player.is_playing();
                let glyph = if playing { Glyph::Pause } else { Glyph::Play };
                let tip = if playing { "일시정지" } else { "재생" };
                if round_button(ui, 40.0, glyph, true).on_hover_text(tip).clicked() {
                    if self.player.current_path().is_empty() {
                        self.play_next();
                    } else {
                        self.player.toggle();
                    }
                }
                if round_button(ui, 32.0, Glyph::Next, false)
                    .on_hover_text("다음 곡")
                    .clicked()
                {
                    self.play_next();
                }
                if round_button(ui, 28.0, Glyph::Stop, false)
                    .on_hover_text("정지")
                    .clicked()
                {
                    self.player.stop();
                }
            },
        );

        let mut seek = if duration.as_secs_f32() > 0.0 {
            (position.as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bar_w = (width - 2.0 * 46.0 - 16.0).clamp(80.0, 560.0);
        ui.allocate_ui_with_layout(
            vec2(bar_w + 2.0 * 46.0 + 8.0, 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                fixed_time(ui, &format_time(position), Align2::RIGHT_CENTER);
                if streaming {
                    ui.add(
                        egui::ProgressBar::new(seek)
                            .desired_width(bar_w)
                            .desired_height(4.0),
                    );
                } else {
                    ui.spacing_mut().slider_width = bar_w;
                    let response =
                        ui.add(egui::Slider::new(&mut seek, 0.0..=1.0).show_value(false));
                    if response.drag_stopped() || (response.clicked() && !response.dragged()) {
                        self.player.seek(std::time::Duration::from_secs_f32(
                            (seek * duration.as_secs_f32()).max(0.0),
                        ));
                    }
                }
                fixed_time(ui, &format_time(duration), Align2::LEFT_CENTER);
            },
        );
    }

    fn modes(&mut self, ui: &mut Ui) {
        // Right to left: the menu first, then the volume.
        ui.menu_button(RichText::new("⚙ 재생 방식"), |ui| {
            ui.label(RichText::new("재생 순서").small().color(muted()));
            if ui
                .radio(self.player.order_mode() == OrderMode::Normal, "순서대로")
                .clicked()
            {
                self.player.set_order_mode(OrderMode::Normal);
            }
            if ui
                .radio(self.player.order_mode() == OrderMode::Shuffle, "섞어서")
                .clicked()
            {
                self.player.set_order_mode(OrderMode::Shuffle);
            }
            ui.separator();
            ui.label(RichText::new("다 들으면").small().color(muted()));
            for (mode, label) in [
                (RepeatMode::StopCurrent, "이 곡만 듣고 멈춤"),
                (RepeatMode::RepeatOne, "이 곡 반복"),
                (RepeatMode::PlayThrough, "목록 끝까지"),
                (RepeatMode::RepeatQueue, "목록 전체 반복"),
            ] {
                if ui.radio(self.player.repeat_mode() == mode, label).clicked() {
                    self.player.set_repeat_mode(mode);
                }
            }
            ui.separator();
            ui.checkbox(&mut self.state.auto_dj, "AI 자동 DJ")
                .on_hover_text("곡이 끝나면 AI가 다음 곡을 골라요");
            ui.checkbox(&mut self.state.media_keys, "키보드 미디어 키 쓰기")
                .on_hover_text("창이 뒤에 있어도 ⏯ ⏭ ⏮ 키로 조작해요");
            if cfg!(windows) && self.state.media_keys && self.state.media_keys_active == 0 {
                ui.label(
                    RichText::new("다른 프로그램이 미디어 키를 쓰고 있어요")
                        .small()
                        .color(muted()),
                );
            }
            ui.separator();
            ui.label(RichText::new("단축키").small().color(muted()));
            for (key, what) in [
                ("Space", "재생 / 일시정지"),
                ("← →", "5초 뒤로 / 앞으로"),
                ("Ctrl + ← →", "이전 곡 / 다음 곡"),
                ("↑ ↓", "볼륨"),
                ("Ctrl + F", "곡 검색"),
                ("⏯ ⏭ ⏮", "키보드 미디어 키"),
            ] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(key).small().monospace());
                    ui.label(RichText::new(what).small().color(muted()));
                });
            }
            if !self.state.queue.is_empty() {
                ui.separator();
                ui.label(RichText::new(self.queue_label()).small().color(muted()));
                if ui.button("재생 목록 비우기").clicked() {
                    self.state.queue.clear();
                    self.state.folder_queue = None;
                    ui.close_menu();
                }
            }
        });

        let mut volume = self.player.volume();
        ui.spacing_mut().slider_width = 84.0;
        if ui
            .add(egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false))
            .on_hover_text(format!("볼륨 {}%", (volume * 100.0).round()))
            .changed()
        {
            self.player.set_volume(volume);
        }
        let icon = if volume <= 0.01 { "🔇" } else { "🔈" };
        ui.label(RichText::new(icon).color(muted()));

        // What is playing from (a folder, the AI queue) and the DJ badge.
        ui.vertical(|ui| {
            ui.add_space(12.0);
            if self.state.auto_dj {
                ui.label(RichText::new("AI DJ 켜짐").small().color(accent()));
            }
            if !self.state.queue.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(self.queue_label()).small().color(muted()))
                        .truncate(),
                );
            }
        });
    }

    fn queue_label(&self) -> String {
        if let Some((name, _)) = &self.state.folder_queue {
            if self.queue_is_folder_queue() {
                return format!("{name} · {}곡", self.state.queue.len());
            }
        }
        format!("재생 목록 {}곡", self.state.queue.len())
    }

    // ------------------------------------------------------------------
    // Playing
    // ------------------------------------------------------------------

    /// Play every song of a folder ("" = the whole library), in list order.
    pub fn play_folder(&mut self, scope: &str) {
        let in_scope: Vec<&Track> = tracks_for_scope(self.tracks, self.state, scope);
        // The whole folder plays, not just what the search shows.
        let saved_search = std::mem::take(&mut self.state.search);
        let ordered: Vec<Track> = self
            .visible_tracks(&in_scope, scope)
            .into_iter()
            .cloned()
            .collect();
        self.state.search = saved_search;
        if ordered.is_empty() {
            self.state.status = "이 폴더에는 재생할 곡이 없어요.".into();
            return;
        }
        self.set_folder_queue(scope, &ordered);
        let first = if self.player.order_mode() == OrderMode::Shuffle {
            use rand::Rng;
            rand::thread_rng().gen_range(0..ordered.len())
        } else {
            0
        };
        let path = ordered[first].path.clone();
        self.play_path(&path);
    }

    /// A song clicked in the list: the list becomes the queue, unless the
    /// assistant built a queue of its own.
    fn play_from_list(&mut self, rows: &[Track], index: usize, scope: &str) {
        let custom_queue = !self.state.queue.is_empty() && !self.queue_is_folder_queue();
        if !custom_queue {
            self.set_folder_queue(scope, rows);
        }
        let path = rows[index].path.clone();
        self.play_path(&path);
    }

    fn queue_is_folder_queue(&self) -> bool {
        match &self.state.folder_queue {
            Some((_, paths)) => paths
                .iter()
                .map(|s| s.as_str())
                .eq(self.state.queue.iter().map(|t| t.path.as_str())),
            None => false,
        }
    }

    fn set_folder_queue(&mut self, scope: &str, tracks: &[Track]) {
        let name = if scope.is_empty() || is_smart_scope(scope) {
            smart_title(scope).to_string()
        } else {
            folders::base_name(scope)
        };
        self.state.queue = tracks.to_vec();
        self.state.folder_queue =
            Some((name, tracks.iter().map(|t| t.path.clone()).collect()));
        self.queue = self.state.queue.clone();
    }

    fn play_path(&mut self, path: &str) {
        if let Err(e) = self.player.play_file(path) {
            self.state.status = format!("재생할 수 없습니다: {e}");
        } else {
            self.state.status.clear();
        }
    }

    pub fn play_next(&mut self) {
        if let Some(path) = self.next_path(true) {
            self.play_path(&path);
        }
    }

    /// True when the current song is the last one the queue would play
    /// (in shuffle: every song has been heard).
    pub fn at_end_of_queue(&self) -> bool {
        let queue = self.active_queue();
        let current = self.player.current_path();
        if queue.is_empty() {
            return true;
        }
        if self.player.order_mode() == OrderMode::Shuffle {
            return !queue
                .iter()
                .any(|t| t.path != current && !self.state.shuffle_history.contains(&t.path));
        }
        queue.last().map(|t| t.path == current).unwrap_or(true)
    }

    fn active_queue(&self) -> &[Track] {
        if self.state.queue.is_empty() {
            &self.queue
        } else {
            &self.state.queue
        }
    }

    /// The song after the current one. `remember` records the current song
    /// as heard (shuffle).
    fn next_path(&mut self, remember: bool) -> Option<String> {
        let current = self.player.current_path().to_string();
        let queue: Vec<String> = self.active_queue().iter().map(|t| t.path.clone()).collect();
        if queue.is_empty() {
            return None;
        }
        if self.player.order_mode() == OrderMode::Shuffle && queue.len() > 1 {
            use rand::seq::SliceRandom;
            if remember && !current.is_empty() && !self.state.shuffle_history.contains(&current) {
                self.state.shuffle_history.push(current.clone());
            }
            let history = &self.state.shuffle_history;
            let mut fresh: Vec<&String> = queue
                .iter()
                .filter(|p| **p != current && !history.contains(p))
                .collect();
            if fresh.is_empty() {
                // Everything was heard: start a new round.
                self.state.shuffle_history.clear();
                if !current.is_empty() {
                    self.state.shuffle_history.push(current.clone());
                }
                fresh = queue.iter().filter(|p| **p != current).collect();
            }
            return fresh.choose(&mut rand::thread_rng()).map(|p| (*p).clone());
        }
        let index = match queue.iter().position(|p| *p == current) {
            Some(i) => (i + 1) % queue.len(),
            None => 0,
        };
        Some(queue[index].clone())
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
        let index = match queue
            .iter()
            .position(|t| t.path == self.player.current_path())
        {
            Some(i) if i > 0 => i - 1,
            Some(_) => queue.len() - 1,
            None => 0,
        };
        let path = queue[index].path.clone();
        self.play_path(&path);
    }

    // ------------------------------------------------------------------
    // Dialogs
    // ------------------------------------------------------------------

    pub fn current_folder_path(&self) -> String {
        if self.state.scope.is_empty() || is_smart_scope(&self.state.scope) {
            self.tree.path.clone()
        } else {
            self.state.scope.clone()
        }
    }

    fn open_new_folder(&mut self, parent: &str) {
        self.state.dialog_error.clear();
        self.state.dialog = Some(FolderDialog::NewFolder {
            parent: parent.to_string(),
            name: next_free_name(self.tree, parent),
        });
    }

    fn open_move(&mut self, paths: Vec<String>) {
        if paths.is_empty() {
            return;
        }
        self.state.dialog_error.clear();
        self.state.dialog = Some(FolderDialog::Move {
            paths,
            target: None,
        });
    }

    fn show_dialog(&mut self, ctx: &egui::Context, actions: &mut Vec<PlayerAction>) {
        let Some(mut dialog) = self.state.dialog.clone() else {
            return;
        };
        // Dim the app behind the dialog.
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::PanelResizeLine,
            egui::Id::new("dialog-dim"),
        ))
        .rect_filled(ctx.screen_rect(), 0.0, Color32::from_black_alpha(120));

        let (title, confirm, danger) = match &dialog {
            FolderDialog::NewFolder { .. } => ("새 폴더", "만들기", false),
            FolderDialog::Rename { .. } => ("폴더 이름 바꾸기", "바꾸기", false),
            FolderDialog::Move { .. } => ("폴더로 옮기기", "옮기기", false),
            FolderDialog::Delete { .. } => ("폴더 지우기", "폴더 지우기", true),
            FolderDialog::Split { .. } => ("가수별로 나누기", "나누기", false),
            FolderDialog::RenameTrack { .. } => ("곡 이름 바꾸기", "바꾸기", false),
            FolderDialog::DeleteTracks { .. } => ("휴지통으로 보내기", "휴지통으로", true),
        };

        let tree = self.tree;
        let mut close = false;
        let mut submit = false;
        egui::Window::new(RichText::new(title).strong().size(16.0))
            .id(egui::Id::new("folder-dialog"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .fixed_size(vec2(380.0, 0.0))
            .show(ctx, |ui| {
                ui.add_space(4.0);
                match &mut dialog {
                    FolderDialog::NewFolder { parent, name } => {
                        ui.label(
                            RichText::new(format!("위치: {}", folder_label(tree, parent)))
                                .small()
                                .color(muted()),
                        );
                        if name_field(ui, name) {
                            submit = true;
                        }
                    }
                    FolderDialog::Rename { path, name } => {
                        ui.label(
                            RichText::new(format!("지금 이름: {}", folders::base_name(path)))
                                .small()
                                .color(muted()),
                        );
                        if name_field(ui, name) {
                            submit = true;
                        }
                        ui.label(
                            RichText::new("안의 곡과 하위 폴더도 함께 옮겨져요.")
                                .small()
                                .color(muted()),
                        );
                    }
                    FolderDialog::Move { paths, target } => {
                        ui.label(format!("{}곡을 어느 폴더로 옮길까요?", paths.len()));
                        ui.add_space(4.0);
                        let mut options =
                            vec![(tree.path.clone(), "♫ 음악 폴더 (맨 위)".to_string(), 0usize)];
                        collect_folders(tree, 0, &mut options);
                        egui::Frame::none()
                            .fill(common::surface())
                            .rounding(8.0)
                            .inner_margin(6.0)
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                    for (path, label, depth) in options {
                                        let selected = target
                                            .as_deref()
                                            .map(|t| folders::same_path(t, &path))
                                            .unwrap_or(false);
                                        let text =
                                            format!("{}{}", "    ".repeat(depth), label);
                                        let row = ui.add_sized(
                                            [ui.available_width(), 26.0],
                                            egui::SelectableLabel::new(selected, text),
                                        );
                                        if row.double_clicked() {
                                            *target = Some(path);
                                            submit = true;
                                        } else if row.clicked() {
                                            *target = Some(path);
                                        }
                                    }
                                });
                            });
                        if ui.button("＋ 새 폴더 만들기").clicked() {
                            let parent = target.clone().unwrap_or_else(|| tree.path.clone());
                            // The songs stay ticked, so the move can go on
                            // as soon as the folder exists.
                            for p in paths.iter() {
                                self.state.checked.insert(p.clone());
                            }
                            let name = next_free_name(tree, &parent);
                            dialog = FolderDialog::NewFolder { parent, name };
                        }
                    }
                    FolderDialog::Delete { path, songs } => {
                        ui.label(format!("\"{}\" 폴더를 지울까요?", folders::base_name(path)));
                        let parent = folder_label(tree, &folders::parent_dir(path));
                        let detail = if *songs > 0 {
                            format!("안의 {songs}곡은 지우지 않고 {parent}(으)로 옮겨요.")
                        } else {
                            "빈 폴더예요. 음악 파일은 지워지지 않아요.".to_string()
                        };
                        ui.label(RichText::new(detail).small().color(muted()));
                        ui.label(
                            RichText::new("음악이 아닌 파일이 있으면 지우지 않아요.")
                                .small()
                                .color(muted()),
                        );
                    }
                    FolderDialog::Split { path, plan } => {
                        if plan.is_empty() {
                            ui.label(format!(
                                "\"{}\" 바로 안에 가수를 알 수 있는 곡이 없어요.",
                                folder_label(tree, path)
                            ));
                            ui.label(
                                RichText::new(
                                    "파일 이름이 \"가수 - 제목\"이거나 가수 태그가 있어야 해요.",
                                )
                                .small()
                                .color(muted()),
                            );
                        } else {
                            let mut groups: std::collections::BTreeMap<&str, usize> =
                                Default::default();
                            for (_, artist) in plan.iter() {
                                *groups.entry(artist.as_str()).or_default() += 1;
                            }
                            ui.label(format!(
                                "{}곡을 가수 {}명의 폴더로 나눠요.",
                                plan.len(),
                                groups.len()
                            ));
                            ui.add_space(4.0);
                            egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                                for (artist, count) in groups {
                                    ui.label(
                                        RichText::new(format!("📁 {artist}  ·  {count}곡"))
                                            .small(),
                                    );
                                }
                            });
                            ui.label(
                                RichText::new("가수를 모르는 곡은 그대로 둬요.")
                                    .small()
                                    .color(muted()),
                            );
                        }
                    }
                    FolderDialog::RenameTrack { path, name } => {
                        let ext = std::path::Path::new(path.as_str())
                            .extension()
                            .map(|e| e.to_string_lossy().to_string())
                            .unwrap_or_default();
                        ui.label(
                            RichText::new(format!(
                                "파일 이름만 바뀌어요. 확장자(.{ext})는 그대로예요."
                            ))
                            .small()
                            .color(muted()),
                        );
                        if name_field(ui, name) {
                            submit = true;
                        }
                        ui.label(
                            RichText::new("\"가수 - 제목\"으로 쓰면 가수별 나누기에 쓰여요.")
                                .small()
                                .color(muted()),
                        );
                    }
                    FolderDialog::DeleteTracks { paths } => {
                        if paths.len() == 1 {
                            ui.label(format!(
                                "\"{}\"을(를) 휴지통으로 보낼까요?",
                                folders::base_name(&paths[0])
                            ));
                        } else {
                            ui.label(format!("{}곡을 휴지통으로 보낼까요?", paths.len()));
                        }
                        ui.label(
                            RichText::new("휴지통에서 다시 꺼낼 수 있어요.")
                                .small()
                                .color(muted()),
                        );
                    }
                }

                if !self.state.dialog_error.is_empty() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&self.state.dialog_error)
                            .small()
                            .color(common::err_color()),
                    );
                }

                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let fill = if danger { common::err_color() } else { accent() };
                    let enabled = match &dialog {
                        FolderDialog::Move { target, .. } => target.is_some(),
                        FolderDialog::Split { plan, .. } => !plan.is_empty(),
                        _ => true,
                    };
                    if ui
                        .add_enabled(
                            enabled,
                            egui::Button::new(
                                RichText::new(confirm).strong().color(Color32::WHITE),
                            )
                            .fill(fill)
                            .min_size(vec2(84.0, 30.0)),
                        )
                        .clicked()
                    {
                        submit = true;
                    }
                    if ui
                        .add(egui::Button::new("취소").min_size(vec2(64.0, 30.0)))
                        .clicked()
                    {
                        close = true;
                    }
                });
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }

        if submit && !close {
            match self.submit_dialog(&dialog) {
                Ok(action) => {
                    actions.push(action);
                    close = true;
                }
                Err(message) => self.state.dialog_error = message,
            }
        }
        if close {
            self.state.dialog = None;
            self.state.dialog_error.clear();
        } else {
            self.state.dialog = Some(dialog);
        }
    }

    fn submit_dialog(&self, dialog: &FolderDialog) -> Result<PlayerAction, String> {
        match dialog {
            FolderDialog::NewFolder { parent, name } => {
                let name = folders::validate_name(name)?;
                if let Some(node) = find_node(self.tree, parent) {
                    if node.children.iter().any(|c| c.name.eq_ignore_ascii_case(&name)) {
                        return Err(format!("'{name}' 폴더가 이미 있어요."));
                    }
                }
                Ok(PlayerAction::CreateFolder {
                    parent: parent.clone(),
                    name,
                })
            }
            FolderDialog::Rename { path, name } => {
                let name = folders::validate_name(name)?;
                Ok(PlayerAction::RenameFolder {
                    path: path.clone(),
                    name,
                })
            }
            FolderDialog::Move { paths, target } => {
                let target = target.clone().ok_or("옮길 폴더를 골라주세요.")?;
                Ok(PlayerAction::MoveTracks {
                    paths: paths.clone(),
                    target,
                })
            }
            FolderDialog::Delete { path, .. } => {
                Ok(PlayerAction::DeleteFolder { path: path.clone() })
            }
            FolderDialog::Split { path, plan } => Ok(PlayerAction::SplitByArtist {
                path: path.clone(),
                plan: plan.clone(),
            }),
            FolderDialog::RenameTrack { path, name } => {
                let name = folders::validate_name(name)?;
                Ok(PlayerAction::RenameTrack {
                    path: path.clone(),
                    name,
                })
            }
            FolderDialog::DeleteTracks { paths } => Ok(PlayerAction::DeleteTracks {
                paths: paths.clone(),
            }),
        }
    }

    fn show_drag_preview(&self, ctx: &egui::Context) {
        let Some(payload) = egui::DragAndDrop::payload::<DraggedSongs>(ctx) else {
            return;
        };
        let Some(pointer) = ctx.pointer_interact_pos() else {
            return;
        };
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        egui::Area::new(egui::Id::new("drag-songs"))
            .order(egui::Order::Tooltip)
            .fixed_pos(pointer + vec2(14.0, 10.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(format!("🎵 {}곡 · 폴더에 놓으면 옮겨져요", payload.0.len()));
                });
            });
    }

    // ------------------------------------------------------------------

    fn is_expanded(&self, path: &str) -> bool {
        self.state
            .expanded
            .iter()
            .any(|p| folders::same_path(p, path))
    }

    fn toggle_expanded(&mut self, path: &str) {
        if self.is_expanded(path) {
            self.state.expanded.retain(|p| !folders::same_path(p, path));
        } else {
            self.state.expanded.push(path.to_string());
        }
    }
}

// ----------------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------------

/// The songs of a folder, or of one of the lists (♥, recent, most played).
pub fn tracks_for_scope<'t>(
    tracks: &'t [Track],
    state: &PlayerTabState,
    scope: &str,
) -> Vec<&'t Track> {
    let by_path = |path: &str| tracks.iter().find(|t| t.path == path);
    match scope {
        "" => tracks.iter().collect(),
        SCOPE_FAVORITES => tracks
            .iter()
            .filter(|t| state.favorites.contains(&t.path))
            .collect(),
        SCOPE_RECENT => {
            let mut seen = BTreeSet::new();
            state
                .recent
                .iter()
                .rev()
                .filter(|p| seen.insert(p.as_str()))
                .filter_map(|p| by_path(p))
                .take(SMART_LIST_LEN)
                .collect()
        }
        SCOPE_MOST => {
            let mut counted: Vec<(&Track, u32)> = tracks
                .iter()
                .filter_map(|t| state.play_counts.get(&t.path).map(|n| (t, *n)))
                .filter(|(_, n)| *n > 0)
                .collect();
            counted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.title.cmp(&b.0.title)));
            counted
                .into_iter()
                .take(SMART_LIST_LEN)
                .map(|(t, _)| t)
                .collect()
        }
        folder => tracks
            .iter()
            .filter(|t| folders::is_inside(&t.path, folder))
            .collect(),
    }
}

pub fn display_title(track: &Track) -> String {
    if track.title.trim().is_empty() {
        track.file_name.clone()
    } else {
        track.title.clone()
    }
}

pub fn find_node<'t>(node: &'t FolderNode, path: &str) -> Option<&'t FolderNode> {
    if folders::same_path(&node.path, path) {
        return Some(node);
    }
    node.children.iter().find_map(|child| find_node(child, path))
}

/// Every folder below `node` as (path, label, depth), depth first.
pub fn collect_folders(node: &FolderNode, depth: usize, out: &mut Vec<(String, String, usize)>) {
    for child in &node.children {
        out.push((child.path.clone(), format!("📁 {}", child.name), depth + 1));
        collect_folders(child, depth + 1, out);
    }
}

/// "음악 폴더" for the root, "A › B" for anything below it.
fn folder_label(tree: &FolderNode, path: &str) -> String {
    let relative = folders::relative_to(&tree.path, path);
    if relative.is_empty() {
        "음악 폴더".to_string()
    } else {
        relative.replace('\\', " › ")
    }
}

/// A name text field that takes the focus. Returns true on Enter.
fn name_field(ui: &mut Ui, name: &mut String) -> bool {
    let edit = ui.add(
        egui::TextEdit::singleline(name)
            .desired_width(f32::INFINITY)
            .margin(vec2(10.0, 7.0)),
    );
    if ui.memory(|m| m.focused().is_none()) {
        edit.request_focus();
    }
    edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

/// "새 폴더", "새 폴더 2", ... whichever is free inside `parent`.
fn next_free_name(tree: &FolderNode, parent: &str) -> String {
    let taken: Vec<String> = find_node(tree, parent)
        .map(|n| n.children.iter().map(|c| c.name.to_lowercase()).collect())
        .unwrap_or_default();
    let mut name = "새 폴더".to_string();
    let mut n = 2;
    while taken.contains(&name.to_lowercase()) {
        name = format!("새 폴더 {n}");
        n += 1;
    }
    name
}

/// A stable colour per song for the letter tile.
fn tile_color(path: &str) -> Color32 {
    let hash = path
        .bytes()
        .fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    const PALETTE: [(u8, u8, u8); 8] = [
        (124, 77, 255),
        (99, 102, 241),
        (236, 72, 153),
        (20, 184, 166),
        (245, 158, 11),
        (59, 130, 246),
        (168, 85, 247),
        (239, 68, 68),
    ];
    let (r, g, b) = PALETTE[(hash % PALETTE.len() as u32) as usize];
    Color32::from_rgb(r, g, b).gamma_multiply(0.75)
}

fn fixed_time(ui: &mut Ui, text: &str, align: Align2) {
    let (rect, _) = ui.allocate_exact_size(vec2(42.0, 18.0), Sense::hover());
    let x = if align == Align2::RIGHT_CENTER {
        rect.right()
    } else {
        rect.left()
    };
    ui.painter().text(
        pos2(x, rect.center().y),
        align,
        text,
        FontId::monospace(11.5),
        muted(),
    );
}

#[derive(Clone, Copy)]
enum Glyph {
    Play,
    Pause,
    Next,
    Previous,
    Stop,
}

/// A round transport button with a painted icon (no font glyph needed).
fn round_button(ui: &mut Ui, size: f32, glyph: Glyph, primary: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let painter = ui.painter();
    let center = rect.center();
    let fill = if primary {
        if response.hovered() {
            common::accent_hover()
        } else {
            accent()
        }
    } else if response.hovered() {
        common::hover_fill()
    } else {
        Color32::TRANSPARENT
    };
    painter.circle_filled(center, size / 2.0, fill);
    let color = if primary {
        Color32::WHITE
    } else {
        common::text_strong()
    };
    let s = size * 0.2;
    match glyph {
        Glyph::Play => draw_play_icon(painter, center + vec2(s * 0.15, 0.0), s * 1.1, color),
        Glyph::Pause => {
            for dx in [-s * 0.45, s * 0.45] {
                painter.rect_filled(
                    Rect::from_center_size(center + vec2(dx, 0.0), vec2(s * 0.5, s * 1.9)),
                    1.0,
                    color,
                );
            }
        }
        Glyph::Next | Glyph::Previous => {
            let dir = if matches!(glyph, Glyph::Next) { 1.0 } else { -1.0 };
            let tip = center + vec2(dir * s * 0.55, 0.0);
            let base_x = center.x - dir * s * 0.75;
            painter.add(egui::Shape::convex_polygon(
                vec![
                    pos2(base_x, center.y - s * 0.85),
                    tip,
                    pos2(base_x, center.y + s * 0.85),
                ],
                color,
                Stroke::NONE,
            ));
            painter.rect_filled(
                Rect::from_center_size(
                    pos2(tip.x + dir * s * 0.2, center.y),
                    vec2(s * 0.3, s * 1.7),
                ),
                0.5,
                color,
            );
        }
        Glyph::Stop => {
            painter.rect_filled(
                Rect::from_center_size(center, vec2(s * 1.3, s * 1.3)),
                1.5,
                color,
            );
        }
    }
    response
}

fn draw_play_icon(painter: &egui::Painter, center: egui::Pos2, size: f32, color: Color32) {
    painter.add(egui::Shape::convex_polygon(
        vec![
            pos2(center.x - size * 0.6, center.y - size * 0.8),
            pos2(center.x + size * 0.8, center.y),
            pos2(center.x - size * 0.6, center.y + size * 0.8),
        ],
        color,
        Stroke::NONE,
    ));
}

fn draw_chevron(painter: &egui::Painter, center: egui::Pos2, open: bool, color: Color32) {
    let s = 3.5;
    let points = if open {
        vec![
            pos2(center.x - s, center.y - s * 0.5),
            pos2(center.x, center.y + s * 0.6),
            pos2(center.x + s, center.y - s * 0.5),
        ]
    } else {
        vec![
            pos2(center.x - s * 0.5, center.y - s),
            pos2(center.x + s * 0.6, center.y),
            pos2(center.x - s * 0.5, center.y + s),
        ]
    };
    painter.add(egui::Shape::line(points, Stroke::new(1.5_f32, color)));
}

fn draw_checkbox(painter: &egui::Painter, center: egui::Pos2, checked: bool, hovered: bool) {
    let rect = Rect::from_center_size(center, vec2(16.0, 16.0));
    if checked {
        painter.rect_filled(rect, 4.0, accent());
        painter.add(egui::Shape::line(
            vec![
                pos2(rect.left() + 3.5, rect.center().y),
                pos2(rect.left() + 6.8, rect.bottom() - 4.0),
                pos2(rect.right() - 3.5, rect.top() + 4.0),
            ],
            Stroke::new(2.0_f32, Color32::WHITE),
        ));
    } else {
        let color = if hovered { common::text_strong() } else { muted() };
        painter.rect_stroke(rect, 4.0, Stroke::new(1.3_f32, color));
    }
}

fn draw_equalizer(painter: &egui::Painter, center: egui::Pos2, playing: bool, time: f64) {
    for (i, phase) in [0.0f64, 1.3, 2.6].iter().enumerate() {
        let h = if playing {
            4.0 + 8.0 * (((time * 6.0 + phase).sin() + 1.0) / 2.0) as f32
        } else {
            5.0
        };
        let x = center.x - 5.0 + i as f32 * 5.0;
        painter.rect_filled(
            Rect::from_min_max(pos2(x - 1.5, center.y + 6.0 - h), pos2(x + 1.5, center.y + 6.0)),
            1.0,
            accent(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, path: &str, children: Vec<FolderNode>) -> FolderNode {
        FolderNode {
            name: name.into(),
            path: path.into(),
            tracks: Vec::new(),
            children,
        }
    }

    #[test]
    fn new_folder_names_do_not_clash() {
        let tree = node(
            "전체 음악",
            "C:\\M",
            vec![
                node("새 폴더", "C:\\M\\새 폴더", vec![]),
                node("새 폴더 2", "C:\\M\\새 폴더 2", vec![]),
            ],
        );
        assert_eq!(next_free_name(&tree, "C:\\M"), "새 폴더 3");
        assert_eq!(next_free_name(&tree, "C:\\M\\새 폴더"), "새 폴더");
        assert!(find_node(&tree, "c:\\m\\새 폴더 2").is_some());
        let mut out = Vec::new();
        collect_folders(&tree, 0, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(folder_label(&tree, "C:\\M"), "음악 폴더");
        assert_eq!(folder_label(&tree, "C:\\M\\새 폴더"), "새 폴더");
    }

    #[test]
    fn the_lists_above_the_folders() {
        let song = |name: &str| Track {
            path: format!("C:\\M\\{name}.mp3"),
            title: name.into(),
            ..Default::default()
        };
        let tracks = vec![song("a"), song("b"), song("c")];
        let mut state = PlayerTabState::default();
        state.toggle_favorite("C:\\M\\b.mp3");
        state.recent = vec![
            "C:\\M\\a.mp3".into(),
            "C:\\M\\c.mp3".into(),
            "C:\\M\\a.mp3".into(),
            "C:\\M\\gone.mp3".into(),
        ];
        state.play_counts.insert("C:\\M\\c.mp3".into(), 5);
        state.play_counts.insert("C:\\M\\a.mp3".into(), 2);

        let titles = |scope: &str| -> Vec<String> {
            tracks_for_scope(&tracks, &state, scope)
                .iter()
                .map(|t| t.title.clone())
                .collect()
        };
        assert_eq!(titles(SCOPE_FAVORITES), ["b"]);
        // Newest first, each song once, deleted songs left out.
        assert_eq!(titles(SCOPE_RECENT), ["a", "c"]);
        assert_eq!(titles(SCOPE_MOST), ["c", "a"]);

        // A rename keeps the heart and the count.
        state.remap_paths(&|p: &str| p.replace("b.mp3", "bb.mp3").replace("c.mp3", "cc.mp3"));
        assert!(state.is_favorite("C:\\M\\bb.mp3"));
        assert_eq!(state.play_counts.get("C:\\M\\cc.mp3"), Some(&5));
        // A deleted song leaves every list.
        state.forget_paths(&["C:\\M\\bb.mp3".to_string()]);
        assert!(state.favorites.is_empty());
        assert!(!state.toggle_favorite("x") || state.is_favorite("x"));
    }

    #[test]
    fn deleted_songs_leave_the_queue() {
        let mut state = PlayerTabState::default();
        let track = |p: &str| Track {
            id: p.into(),
            path: p.into(),
            file_name: folders::base_name(p),
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            ext: "mp3".into(),
            size: 0,
            modified_at: 0,
        };
        state.queue = vec![track("C:\\M\\a.mp3"), track("C:\\M\\b.mp3")];
        state.checked.insert("C:\\M\\a.mp3".into());
        state.forget_paths(&["c:\\m\\A.mp3".to_string()]);
        assert_eq!(state.queue.len(), 1);
        assert_eq!(state.queue[0].path, "C:\\M\\b.mp3");
        assert!(state.checked.is_empty());
    }

    #[test]
    fn remembered_paths_follow_a_rename() {
        let mut state = PlayerTabState {
            scope: "C:\\M\\Old".into(),
            expanded: vec!["C:\\M\\Old".into(), "C:\\M\\Other".into()],
            ..Default::default()
        };
        state.checked.insert("C:\\M\\Old\\a.mp3".into());
        state.remap_paths(&|p: &str| folders::remap(p, "C:\\M\\Old", "C:\\M\\New"));
        assert_eq!(state.scope, "C:\\M\\New");
        assert_eq!(
            state.expanded,
            vec!["C:\\M\\New".to_string(), "C:\\M\\Other".to_string()]
        );
        assert!(state.checked.contains("C:\\M\\New\\a.mp3"));
    }
}
