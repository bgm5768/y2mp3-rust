//! Home tab: a chat with the AI DJ that controls the player and downloads.

use egui::RichText;

/// Who wrote a chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ChatRole {
    User,
    Assistant,
}

/// One line of the conversation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub text: String,
    #[serde(default)]
    pub thinking: String,
}

impl ChatMessage {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            text: text.into(),
            thinking: String::new(),
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            text: text.into(),
            thinking: String::new(),
        }
    }

    pub fn assistant_with_thinking(text: impl Into<String>, thinking: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            text: text.into(),
            thinking: thinking.into(),
        }
    }
}

pub struct AiTabState {
    /// The request the user is typing.
    pub prompt_input: String,
    /// The last request (used when the assistant picks the actions).
    pub last_prompt: String,
    pub selected_account: String,
    pub selected_model: String,
    pub status: String,
    pub busy: bool,
    pub last_picked: String,
    /// The conversation with the assistant.
    pub messages: Vec<ChatMessage>,
    /// Live step log shown while `busy` is true.
    pub live_thinking: Vec<String>,
    /// A library clean-up plan waiting for the user's confirmation.
    pub pending_tidy: Vec<crate::providers::FilePlan>,
    /// Last non-trivial topic (title/keyword) the user asked about, kept
    /// even after the chat scrolls past it.
    pub last_topic: String,
    /// Rolling memory of recent user requests so older context survives the
    /// sliding window.
    pub topic_memory: Vec<String>,
    /// Most recent search results `(url_or_path, title)` so follow-ups like
    /// "두 번째 거 틀어줘" or "그거 받아줘" can refer to them across turns.
    pub last_search_results: Vec<(String, String)>,
    /// Index of the assistant bubble owned by the active request so follow-up
    /// status lines merge into one bubble instead of splitting.
    pub turn_msg_idx: Option<usize>,
    /// Metadata of the most recently generated AI song for follow-up edits.
    pub last_generated: Option<GeneratedMeta>,
    /// Lyrics saved for AI-generated tracks keyed by file path.
    pub lyrics_by_path: std::collections::HashMap<String, String>,
    /// Whether the mini upcoming-queue drawer inside the now-playing card is open.
    pub show_queue: bool,
    /// Whether the lyrics drawer inside the now-playing card is open.
    pub show_lyrics: bool,
}

/// Metadata remembered for a generated song so follow-ups like
/// "아까 만든 거 2분짜리로" or "가사만 바꿔서" work seamlessly.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct GeneratedMeta {
    pub path: String,
    pub title: String,
    pub caption: String,
    pub lyrics: String,
    pub duration: f32,
}

/// A chat-triggered download that is still running.
#[derive(Debug, Clone)]
pub struct DownloadActivity {
    pub title: String,
    pub percent: f32,
    /// Number of downloads that are still active.
    pub count: usize,
}

impl Default for AiTabState {
    fn default() -> Self {
        Self {
            prompt_input: String::new(),
            last_prompt: String::new(),
            selected_account: String::new(),
            selected_model: String::new(),
            status: "무엇을 찾아볼까요? 원하는 곡을 문장으로 적어주세요.".into(),
            busy: false,
            last_picked: String::new(),
            messages: Vec::new(),
            live_thinking: Vec::new(),
            pending_tidy: Vec::new(),
            last_topic: String::new(),
            topic_memory: Vec::new(),
            last_search_results: Vec::new(),
            turn_msg_idx: None,
            last_generated: None,
            lyrics_by_path: std::collections::HashMap::new(),
            show_queue: false,
            show_lyrics: false,
        }
    }
}

pub enum AiAction {
    /// The user sent a request.
    Send(String),
    RefreshUsage,
    /// Copy the whole conversation.
    CopyChat,
    /// Apply the library clean-up plan.
    ApplyTidy,
    /// Stop the running request.
    Cancel,
    /// Clear the conversation and start over.
    NewChat,
    /// Player controls from the top now-playing card.
    PrevTrack,
    TogglePlay,
    NextTrack,
    Seek(std::time::Duration),
    /// Play an upcoming queued track immediately.
    PlayNow(String),
    /// Remove a track from the upcoming queue.
    RemoveFromQueue(String),
}

pub struct AiTabView<'a> {
    pub state: &'a mut AiTabState,
    pub accounts: Vec<(String, String, bool)>,
    pub models: Vec<crate::providers::ModelInfo>,
    pub usage_by_account: &'a [(String, String)],
    /// Provider that is used automatically (the signed-in account).
    pub active_provider: String,
    /// Download started from the chat, shown at the top right while it runs.
    pub download_activity: Option<DownloadActivity>,
    /// What is playing right now (shown in the chat).
    pub now_playing: String,
    pub current_path: String,
    /// The current track is a live YouTube stream.
    pub streaming: bool,
    /// Ad/sponsor segments removed from the current stream.
    pub skipped_ads: usize,
    pub thumbnail_bytes: &'a std::collections::HashMap<String, Vec<u8>>,
    pub thumbnail_textures: &'a mut std::collections::HashMap<String, egui::TextureHandle>,
    pub is_playing: bool,
    pub position: std::time::Duration,
    pub duration: std::time::Duration,
    /// Upcoming tracks `(path, title)` shown in the mini queue chip.
    pub next_up: Vec<(String, String)>,
    /// Lyrics for the currently playing AI-generated track (if any).
    pub current_lyrics: String,
}

impl AiTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<AiAction> {
        use crate::ui::common;
        let mut actions = Vec::new();

        // Chat downloads are announced at the top right of the conversation.
        if let Some(activity) = &self.download_activity {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 22.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.add(
                        egui::ProgressBar::new((activity.percent / 100.0).clamp(0.0, 1.0))
                            .desired_width(90.0)
                            .show_percentage(),
                    );
                    let label = if activity.count > 1 {
                        format!("다운로드 중 {}곡 · {}", activity.count, activity.title)
                    } else {
                        format!("다운로드 중 · {}", activity.title)
                    };
                    ui.add(
                        egui::Label::new(RichText::new(label).small().color(common::muted()))
                            .truncate(),
                    );
                },
            );
        }

        // Now playing (compact) with basic playback controls.
        if !self.now_playing.is_empty() || !self.current_path.is_empty() {
            common::card()
                .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.horizontal(|ui| {
                            self.now_playing_cover(ui);
                            ui.add_space(4.0);
                            let controls_w = 104.0;
                            let info_w = (ui.available_width() - controls_w).max(80.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(info_w, 44.0),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.label(
                                        RichText::new("지금 재생 중")
                                            .size(11.5)
                                            .color(common::muted()),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&self.now_playing)
                                                .strong()
                                                .color(common::text_strong()),
                                        )
                                        .truncate(),
                                    );
                                    if self.streaming {
                                        let label = if self.skipped_ads > 0 {
                                            format!(
                                                "YouTube 스트리밍 · 광고 {}구간 스킵",
                                                self.skipped_ads
                                            )
                                        } else {
                                            "YouTube 스트리밍 · 광고 없음".to_string()
                                        };
                                        common::badge(ui, &label, common::accent());
                                    }
                                },
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("⏭")
                                                    .size(14.0)
                                                    .color(common::text_strong()),
                                            )
                                            .frame(false)
                                            .min_size(egui::vec2(26.0, 26.0)),
                                        )
                                        .on_hover_text("다음 곡")
                                        .clicked()
                                    {
                                        actions.push(AiAction::NextTrack);
                                    }
                                    let play_icon = if self.is_playing { "⏸" } else { "▶" };
                                    let play_tip = if self.is_playing { "일시정지" } else { "재생" };
                                    let (rect, resp) = ui.allocate_exact_size(
                                        egui::vec2(30.0, 30.0),
                                        egui::Sense::click(),
                                    );
                                    let fill = if resp.hovered() {
                                        common::accent().gamma_multiply(0.85)
                                    } else {
                                        common::accent()
                                    };
                                    ui.painter().circle_filled(rect.center(), 15.0, fill);
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        play_icon,
                                        egui::FontId::proportional(13.0),
                                        egui::Color32::WHITE,
                                    );
                                    if resp
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(play_tip)
                                        .clicked()
                                    {
                                        actions.push(AiAction::TogglePlay);
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("⏮")
                                                    .size(14.0)
                                                    .color(common::text_strong()),
                                            )
                                            .frame(false)
                                            .min_size(egui::vec2(26.0, 26.0)),
                                        )
                                        .on_hover_text("이전 곡")
                                        .clicked()
                                    {
                                        actions.push(AiAction::PrevTrack);
                                    }
                                },
                            );
                        });
                        let total = self.duration.as_secs_f32();
                        if !self.current_path.is_empty() && (total > 0.0 || !self.streaming) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(
                                    RichText::new(crate::player::format_time(self.position))
                                        .size(10.5)
                                        .color(common::muted()),
                                );
                                let max_secs = total.max(1.0);
                                let mut pos = self.position.as_secs_f32().clamp(0.0, max_secs);
                                let slider_w = (ui.available_width() - 40.0).max(60.0);
                                ui.scope(|ui| {
                                    ui.spacing_mut().slider_width = slider_w;
                                    let enabled = total > 0.0 && !self.streaming;
                                    let resp = ui.add_enabled(
                                        enabled,
                                        egui::Slider::new(&mut pos, 0.0..=max_secs)
                                            .show_value(false)
                                            .trailing_fill(true),
                                    );
                                    if enabled && (resp.drag_stopped() || resp.changed()) {
                                        actions.push(AiAction::Seek(
                                            std::time::Duration::from_secs_f32(pos),
                                        ));
                                    }
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(crate::player::format_time(self.duration))
                                                .size(10.5)
                                                .color(common::muted()),
                                        );
                                    },
                                );
                            });
                        }
                        // Compact "다음 곡" & "가사" toggles inside the now-playing card.
                        let has_next = !self.next_up.is_empty();
                        let has_lyrics = !self.current_lyrics.trim().is_empty();
                        if has_next || has_lyrics {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if has_next {
                                    let next_title = &self.next_up[0].1;
                                    let arrow = if self.state.show_queue { "▾" } else { "▸" };
                                    let label = if self.next_up.len() > 1 {
                                        format!(
                                            "{arrow} 다음 곡: {next_title} 외 {}곡",
                                            self.next_up.len() - 1
                                        )
                                    } else {
                                        format!("{arrow} 다음 곡: {next_title}")
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(label)
                                                    .size(11.0)
                                                    .color(common::accent()),
                                            )
                                            .fill(common::accent_soft())
                                            .rounding(10.0),
                                        )
                                        .on_hover_text("예약된 대기열 보기/편집")
                                        .clicked()
                                    {
                                        self.state.show_queue = !self.state.show_queue;
                                    }
                                }
                                if has_lyrics {
                                    let arrow = if self.state.show_lyrics { "▾" } else { "▸" };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(format!("{arrow} 가사"))
                                                    .size(11.0)
                                                    .color(common::text_strong()),
                                            )
                                            .fill(common::line().gamma_multiply(0.4))
                                            .rounding(10.0),
                                        )
                                        .on_hover_text("가사 보기/숨기기")
                                        .clicked()
                                    {
                                        self.state.show_lyrics = !self.state.show_lyrics;
                                    }
                                }
                            });
                            if has_next && self.state.show_queue {
                                egui::Frame::none()
                                    .fill(common::line().gamma_multiply(0.22))
                                    .rounding(8.0)
                                    .inner_margin(egui::Margin::symmetric(8.0, 5.0))
                                    .show(ui, |ui| {
                                        egui::ScrollArea::vertical()
                                            .id_salt("ai-mini-queue")
                                            .max_height(110.0)
                                            .show(ui, |ui| {
                                                for (i, (q_path, q_title)) in
                                                    self.next_up.iter().enumerate()
                                                {
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(format!("{}.", i + 1))
                                                                .size(11.0)
                                                                .color(common::muted()),
                                                        );
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(q_title)
                                                                    .size(11.5)
                                                                    .color(common::text_strong()),
                                                            )
                                                            .truncate(),
                                                        );
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                if ui
                                                                    .add(
                                                                        egui::Button::new(
                                                                            RichText::new("×")
                                                                                .size(11.5)
                                                                                .color(
                                                                                    common::muted(),
                                                                                ),
                                                                        )
                                                                        .frame(false)
                                                                        .small(),
                                                                    )
                                                                    .on_hover_text("대기열에서 제거")
                                                                    .clicked()
                                                                {
                                                                    actions.push(
                                                                        AiAction::RemoveFromQueue(
                                                                            q_path.clone(),
                                                                        ),
                                                                    );
                                                                }
                                                                if ui
                                                                    .add(
                                                                        egui::Button::new(
                                                                            RichText::new("▶")
                                                                                .size(10.5)
                                                                                .color(
                                                                                    common::accent(),
                                                                                ),
                                                                        )
                                                                        .frame(false)
                                                                        .small(),
                                                                    )
                                                                    .on_hover_text("지금 바로 재생")
                                                                    .clicked()
                                                                {
                                                                    actions.push(
                                                                        AiAction::PlayNow(
                                                                            q_path.clone(),
                                                                        ),
                                                                    );
                                                                }
                                                            },
                                                        );
                                                    });
                                                }
                                            });
                                    });
                            }
                            if has_lyrics && self.state.show_lyrics {
                                egui::Frame::none()
                                    .fill(common::line().gamma_multiply(0.22))
                                    .rounding(8.0)
                                    .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                                    .show(ui, |ui| {
                                        egui::ScrollArea::vertical()
                                            .id_salt("ai-lyrics-panel")
                                            .max_height(130.0)
                                            .show(ui, |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(self.current_lyrics.trim())
                                                            .size(11.5)
                                                            .color(common::text_strong()),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                    });
                            }
                        }
                    });
                });
            if self.is_playing {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
            ui.add_space(6.0);
        }

        // Reserve space for the composer and the bottom bar.
        let mut input_height = 132.0;
        if !self.state.pending_tidy.is_empty() {
            input_height += 34.0;
        }
        let chat_height = (ui.available_height() - input_height).max(80.0);

        // The conversation fills the upper part of the screen.
        egui::ScrollArea::vertical()
            .id_salt("ai-chat")
            .auto_shrink([false, false])
            .max_height(chat_height)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                if self.state.messages.is_empty() {
                    if let Some(prompt) = self.empty_state(ui, chat_height) {
                        actions.push(AiAction::Send(prompt));
                    }
                } else {
                    ui.add_space(4.0);
                    for (idx, message) in self.state.messages.iter().enumerate() {
                        chat_bubble(ui, message, idx);
                        ui.add_space(6.0);
                    }
                    if self.state.busy {
                        live_thinking_card(ui, &self.state.live_thinking);
                        ui.add_space(6.0);
                    }
                }
            });

        ui.add_space(6.0);

        // A clean-up plan waits for the user's confirmation.
        if !self.state.pending_tidy.is_empty() {
            ui.horizontal(|ui| {
                common::badge(
                    ui,
                    format!("정리 계획 {}개 준비됨", self.state.pending_tidy.len()),
                    common::accent(),
                );
                if ui.add(common::primary_button("정리 적용")).clicked() {
                    actions.push(AiAction::ApplyTidy);
                }
                if ui.button("취소").clicked() {
                    self.state.pending_tidy.clear();
                }
            });
            ui.add_space(4.0);
        }

        // Composer: a rounded box with the send button inside.
        let mut send = false;
        egui::Frame::none()
            .fill(common::surface())
            .stroke(egui::Stroke::new(1.0_f32, common::line()))
            .rounding(14.0)
            .inner_margin(egui::Margin { left: 12.0, right: 8.0, top: 6.0, bottom: 6.0 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let text_w = (ui.available_width() - 48.0).max(80.0);
                    let output = egui::TextEdit::multiline(&mut self.state.prompt_input)
                        .hint_text("듣고 싶은 노래나 분위기를 적어보세요 (Enter 전송, Shift+Enter 줄바꿈)")
                        .desired_rows(2)
                        .frame(false)
                        .desired_width(text_w)
                        .show(ui);
                    let enter = output.response.has_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                    if enter {
                        // egui already inserted the line break - take it away again.
                        while self.state.prompt_input.ends_with('\n')
                            || self.state.prompt_input.ends_with('\r')
                        {
                            self.state.prompt_input.pop();
                        }
                        send = true;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.state.busy {
                            if round_button(ui, "■", common::err_color(), true)
                                .on_hover_text("취소")
                                .clicked()
                            {
                                actions.push(AiAction::Cancel);
                            }
                        } else {
                            let ready = !self.state.prompt_input.trim().is_empty();
                            if round_button(ui, "↑", common::accent(), ready)
                                .on_hover_text("보내기")
                                .clicked()
                                && ready
                            {
                                send = true;
                            }
                        }
                    });
                });
            });

        if send && !self.state.busy {
            let prompt = self.state.prompt_input.trim().to_string();
            if !prompt.is_empty() {
                self.state.prompt_input.clear();
                actions.push(AiAction::Send(prompt));
            }
        }

        // Bottom bar: account and model on the left, status on the right.
        ui.add_space(4.0);
        let usage = self
            .usage_by_account
            .iter()
            .find(|(id, _)| *id == self.state.selected_account)
            .map(|(_, text)| {
                let mut short = text.replace("요청별 토큰만 집계됩니다", "");
                short = short.replace(" · ", " ");
                short.trim().to_string()
            })
            .filter(|text| !text.is_empty());
        ui.horizontal(|ui| {
            if !self.accounts.is_empty() {
                egui::ComboBox::from_id_salt("ai-account")
                    .width(150.0)
                    .selected_text(
                        self.accounts
                            .iter()
                            .find(|(id, _, _)| *id == self.state.selected_account)
                            .map(|(_, name, _)| name.clone())
                            .unwrap_or_else(|| "계정 선택".into()),
                    )
                    .show_ui(ui, |ui| {
                        for (id, name, logged) in &self.accounts {
                            let text = if *logged {
                                name.clone()
                            } else {
                                format!("{name} (로그인 필요)")
                            };
                            ui.selectable_value(&mut self.state.selected_account, id.clone(), text);
                        }
                    });

                egui::ComboBox::from_id_salt("ai-model")
                    .width(150.0)
                    .selected_text(
                        self.models
                            .iter()
                            .find(|m| m.id == self.state.selected_model)
                            .map(|m| m.label.clone())
                            .unwrap_or_else(|| "모델 선택".into()),
                    )
                    .show_ui(ui, |ui| {
                        for model in &self.models {
                            ui.selectable_value(
                                &mut self.state.selected_model,
                                model.id.clone(),
                                model.label.clone(),
                            );
                        }
                    });

                if ui
                    .add(egui::Button::new("↻").frame(false))
                    .on_hover_text(match &usage {
                        Some(text) => format!("사용량 · {text}\n누르면 새로고침"),
                        None => "사용량 새로고침".to_string(),
                    })
                    .clicked()
                {
                    actions.push(AiAction::RefreshUsage);
                }
            }
            if !self.state.messages.is_empty() {
                if ui
                    .add(egui::Button::new(RichText::new("대화 복사").size(12.0)).frame(false))
                    .on_hover_text("대화 전체를 클립보드로 복사")
                    .clicked()
                {
                    actions.push(AiAction::CopyChat);
                }
            }
            if !self.state.messages.is_empty()
                && !self.state.busy
                && ui
                    .add(egui::Button::new(RichText::new("새 대화").size(12.0)).frame(false))
                    .on_hover_text("대화를 지우고 처음부터 시작")
                    .clicked()
            {
                actions.push(AiAction::NewChat);
            }
            // The greeting already says what to do on an empty chat.
            if !self.state.messages.is_empty() || self.state.busy {
                ui.add(
                    egui::Label::new(
                        RichText::new(self.state.status.clone()).size(12.0).color(common::muted()),
                    )
                    .truncate(),
                );
            }
        });

        actions
    }

    /// Small cover (or a note) for the now-playing card.
    fn now_playing_cover(&mut self, ui: &mut egui::Ui) {
        let size = egui::vec2(44.0, 44.0);
        if !self.current_path.is_empty() && !self.thumbnail_textures.contains_key(&self.current_path) {
            if let Some(bytes) = self.thumbnail_bytes.get(&self.current_path) {
                if let Ok(img) = image::load_from_memory(bytes) {
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    let color_img = egui::ColorImage::from_rgba_unmultiplied(
                        [w as usize, h as usize],
                        rgba.as_flat_samples().as_slice(),
                    );
                    let tex = ui.ctx().load_texture(
                        format!("chat-thumb-{}", self.current_path),
                        color_img,
                        egui::TextureOptions::LINEAR,
                    );
                    self.thumbnail_textures.insert(self.current_path.to_string(), tex);
                }
            }
        }
        if let Some(tex) = self.thumbnail_textures.get(&self.current_path) {
            ui.add(egui::Image::new(tex).fit_to_exact_size(size).rounding(8.0));
        } else {
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter().rect_filled(rect, 8.0, crate::ui::common::accent_soft());
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "♪",
                egui::FontId::proportional(20.0),
                crate::ui::common::accent(),
            );
        }
    }

    /// Greeting with ready-made requests. Returns a request when one is clicked.
    fn empty_state(&self, ui: &mut egui::Ui, height: f32) -> Option<String> {
        use crate::ui::common;
        let mut picked = None;
        ui.add_space(((height - 300.0) / 2.0).clamp(12.0, 120.0));
        ui.vertical_centered(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(56.0, 56.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 16.0, common::accent());
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "♫",
                egui::FontId::proportional(28.0),
                egui::Color32::WHITE,
            );
            ui.add_space(12.0);
            ui.label(
                RichText::new("무엇을 들려드릴까요?")
                    .size(24.0)
                    .strong()
                    .color(common::text_strong()),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new("곡 이름, 가수, 분위기를 말해보세요. 찾아서 받고 바로 틀어드려요.")
                    .size(13.0)
                    .color(common::muted()),
            );
        });
        ui.add_space(18.0);

        let ideas = [
            ("🌙", "잔잔한 노래 틀어줘"),
            ("🚗", "드라이브할 때 들을 노래 찾아줘"),
            ("🎤", "아이유 노래 틀어줘"),
            ("📁", "내 음악 폴더 정리해줘"),
        ];
        let gap = 10.0;
        let total = ui.available_width().min(620.0);
        let card_w = (total - gap) / 2.0;
        let pad = ((ui.available_width() - total) / 2.0).max(0.0);
        for row in ideas.chunks(2) {
            ui.horizontal(|ui| {
                ui.add_space(pad);
                ui.spacing_mut().item_spacing.x = gap;
                for (icon, text) in row {
                    if suggestion_card(ui, icon, text, card_w).clicked() && !self.state.busy {
                        picked = Some(text.to_string());
                    }
                }
            });
            ui.add_space(gap - ui.spacing().item_spacing.y);
        }
        picked
    }
}

/// Live progress card shown while the AI DJ is thinking or executing steps.
fn live_thinking_card(ui: &mut egui::Ui, steps: &[String]) {
    use crate::ui::common;
    let max_w = (ui.available_width() * 0.78).min(640.0);
    egui::Frame::none()
        .fill(common::surface())
        .stroke(egui::Stroke::new(1.0_f32, common::line()))
        .rounding(egui::Rounding { nw: 4.0, ne: 14.0, sw: 14.0, se: 14.0 })
        .inner_margin(egui::Margin::symmetric(12.0, 9.0))
        .show(ui, |ui| {
            ui.set_max_width((max_w - 24.0).max(120.0));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let dots = match (ui.input(|i| i.time) * 2.0) as usize % 4 {
                    0 => "",
                    1 => ".",
                    2 => "..",
                    _ => "...",
                };
                ui.label(
                    RichText::new(format!("AI DJ 생각 중{dots}"))
                        .size(11.5)
                        .strong()
                        .color(common::accent()),
                );
                if steps.is_empty() {
                    ui.label(
                        RichText::new("· 요청 의도를 분석하고 있어요…")
                            .size(11.5)
                            .color(common::muted()),
                    );
                } else {
                    let last_idx = steps.len() - 1;
                    for (i, step) in steps.iter().enumerate() {
                        let is_last = i == last_idx;
                        let prefix = if is_last { "▸" } else { "✓" };
                        let color = if is_last {
                            common::text_strong()
                        } else {
                            common::muted()
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("{prefix} {step}"))
                                    .size(11.5)
                                    .color(color),
                            )
                            .wrap(),
                        );
                    }
                }
            });
        });
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(350));
}

/// One message as a bubble: mine on the right, the AI's on the left.
/// Text is selectable; right-click or the copy button copies the full message.
fn chat_bubble(ui: &mut egui::Ui, message: &ChatMessage, msg_idx: usize) {
    use crate::ui::common;
    let mine = message.role == ChatRole::User;
    let max_w = (ui.available_width() * 0.75).min(620.0);
    let text_color = if mine { egui::Color32::WHITE } else { common::text_strong() };
    let total_w = ui.available_width();

    ui.horizontal(|ui| {
        if mine {
            ui.add_space((total_w - max_w).max(0.0));
        }
        let frame = egui::Frame::none()
            .fill(if mine { common::accent() } else { common::surface() })
            .stroke(if mine {
                egui::Stroke::NONE
            } else {
                egui::Stroke::new(1.0_f32, common::line())
            })
            .rounding(if mine {
                egui::Rounding { nw: 14.0, ne: 4.0, sw: 14.0, se: 14.0 }
            } else {
                egui::Rounding { nw: 4.0, ne: 14.0, sw: 14.0, se: 14.0 }
            })
            .inner_margin(egui::Margin::symmetric(12.0, 8.0));
        let response = frame
            .show(ui, |ui| {
                ui.set_max_width(max_w - 24.0);
                ui.set_min_width(40.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        if !mine {
                            ui.label(RichText::new("AI DJ").size(11.0).color(common::accent()));
                        } else {
                            ui.label(RichText::new("나").size(11.0).color(egui::Color32::from_white_alpha(210)));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let copy = ui
                                .add(egui::Button::new(RichText::new("복사").size(10.0).color(if mine { egui::Color32::from_white_alpha(210) } else { common::muted() }))
                                    .frame(false)
                                    .small())
                                .on_hover_text("메시지 복사");
                            if copy.clicked() {
                                ui.ctx().copy_text(message.text.clone());
                            }
                        });
                    });
                    if !mine && !message.thinking.trim().is_empty() {
                        let toggle_id = ui.make_persistent_id(("ai-thinking-open", msg_idx));
                        let mut open = ui.data_mut(|d| d.get_temp::<bool>(toggle_id).unwrap_or(false));
                        let label = if open {
                            "▾ 생각 과정"
                        } else {
                            "▸ 생각 과정"
                        };
                        let toggle_resp = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(label).size(11.0).color(common::muted()),
                                )
                                .frame(false)
                                .small(),
                            )
                            .on_hover_text(if open { "생각 과정 접기" } else { "생각 과정 펼치기" });
                        if toggle_resp.clicked() {
                            open = !open;
                            ui.data_mut(|d| d.insert_temp(toggle_id, open));
                        }
                        if open {
                            egui::Frame::none()
                                .fill(common::line().gamma_multiply(0.32))
                                .rounding(8.0)
                                .inner_margin(egui::Margin::symmetric(9.0, 6.0))
                                .show(ui, |ui| {
                                    ui.set_max_width((max_w - 42.0).max(80.0));
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(message.thinking.trim())
                                                .size(11.2)
                                                .color(common::muted()),
                                        )
                                        .wrap(),
                                    );
                                });
                            ui.add_space(4.0);
                        }
                    }
                    let mut text = message.text.clone();
                    ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .desired_width((max_w - 24.0).max(80.0))
                            .frame(false)
                            .margin(egui::vec2(0.0, 0.0))
                            .interactive(true)
                            .desired_rows(1)
                            .text_color(text_color),
                    );
                });
            })
            .response;

        response.context_menu(|ui| {
            if ui.button("메시지 복사").clicked() {
                ui.ctx().copy_text(message.text.clone());
                ui.close_menu();
            }
        });
    });
}

/// Round icon button used in the composer.
fn round_button(ui: &mut egui::Ui, icon: &str, color: egui::Color32, enabled: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::click());
    let fill = if !enabled {
        crate::ui::common::line()
    } else if response.hovered() {
        color.gamma_multiply(0.85)
    } else {
        color
    };
    ui.painter().circle_filled(rect.center(), 18.0, fill);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icon,
        egui::FontId::proportional(17.0),
        egui::Color32::WHITE,
    );
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

/// A clickable idea card on the empty chat screen.
fn suggestion_card(ui: &mut egui::Ui, icon: &str, text: &str, width: f32) -> egui::Response {
    use crate::ui::common;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 48.0), egui::Sense::click());
    let hovered = response.hovered();
    ui.painter().rect(
        rect,
        12.0,
        if hovered { common::accent_soft() } else { common::surface() },
        egui::Stroke::new(1.0_f32, if hovered { common::accent() } else { common::line() }),
    );
    ui.painter().text(
        egui::pos2(rect.left() + 22.0, rect.center().y),
        egui::Align2::CENTER_CENTER,
        icon,
        egui::FontId::proportional(16.0),
        common::text_strong(),
    );
    ui.painter().text(
        egui::pos2(rect.left() + 42.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        egui::FontId::proportional(14.0),
        common::text_strong(),
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}
