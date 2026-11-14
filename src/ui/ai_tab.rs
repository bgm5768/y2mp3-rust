//! Home tab: a chat with the AI DJ that controls the player and downloads.

use egui::RichText;

/// Who wrote a chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    User,
    Assistant,
}

/// One line of the conversation.
#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub text: String,
}

impl ChatMessage {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            text: text.into(),
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            text: text.into(),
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
    /// A library clean-up plan waiting for the user's confirmation.
    pub pending_tidy: Vec<crate::providers::FilePlan>,
    /// Last non-trivial topic (title/keyword) the user asked about, kept
    /// even after the chat scrolls past it.
    pub last_topic: String,
    /// Rolling memory of recent user requests so older context survives the
    /// sliding window.
    pub topic_memory: Vec<String>,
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
            pending_tidy: Vec::new(),
            last_topic: String::new(),
            topic_memory: Vec::new(),
        }
    }
}

pub enum AiAction {
    /// The user sent a request.
    Send(String),
    RefreshUsage,
    /// Apply the library clean-up plan.
    ApplyTidy,
    /// Stop the running request.
    Cancel,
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
    pub thumbnail_bytes: &'a std::collections::HashMap<String, Vec<u8>>,
    pub thumbnail_textures: &'a mut std::collections::HashMap<String, egui::TextureHandle>,
}

/// Example requests shown when the conversation is still empty.
const EXAMPLES: [&str; 4] = [
    "조용한 카페 분위기로 계속 틀어줘",
    "J-POP 노래중 스파이에어 은혼 노래 중복안되게 받아줘.",
    "현재 유튜브에서 가장 핫한 트렌드한 영상 받아줘",
    "내 음악 파일 이름이랑 태그 정리하고 장르별로 분류해줘",
];

impl AiTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<AiAction> {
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
                        format!(
                            "다운로드 중 {}곡 · {}",
                            activity.count, activity.title
                        )
                    } else {
                        format!("다운로드 중 · {}", activity.title)
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(label).small().color(egui::Color32::GRAY),
                        )
                        .truncate(),
                    );
                },
            );
        }

        // Now playing (compact) so the user always sees what is on.
        if !self.now_playing.is_empty() || !self.current_path.is_empty() {
            let mut drawn = false;
            egui::Frame::group(ui.style())
                .inner_margin(6.0)
                .fill(ui.visuals().faint_bg_color)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let size = egui::vec2(40.0, 40.0);
                        if !self.current_path.is_empty() {
                            if let Some(tex) = self.thumbnail_textures.get(&self.current_path) {
                                ui.add(egui::Image::new(tex).fit_to_exact_size(size));
                                drawn = true;
                            } else if let Some(bytes) = self.thumbnail_bytes.get(&self.current_path) {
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
                                    ui.add(egui::Image::new(&tex).fit_to_exact_size(size));
                                    self.thumbnail_textures.insert(self.current_path.to_string(), tex);
                                    drawn = true;
                                }
                            }
                        }
                        if !drawn && !self.current_path.is_empty() {
                            ui.allocate_ui_with_layout(
                                size,
                                egui::Layout::centered_and_justified(egui::Direction::TopDown),
                                |ui| {
                                    ui.label(RichText::new("♪").size(18.0).color(egui::Color32::GRAY));
                                },
                            );
                        }
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("지금 재생 중").small().color(egui::Color32::GRAY));
                            ui.add(egui::Label::new(RichText::new(&self.now_playing).strong()).truncate());
                        });
                    });
                });
            ui.add_space(2.0);
        }

        // Top bar: account, model and the usage button.
        if !self.accounts.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("AI").strong());
                egui::ComboBox::from_id_salt("ai-account")
                    .width(160.0)
                    .selected_text(
                        self.accounts
                            .iter()
                            .find(|(id, _, _)| *id == self.state.selected_account)
                            .map(|(_, name, _)| name.clone())
                            .unwrap_or_else(|| "선택".into()),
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
                    .width(160.0)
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

                if ui.button("사용량 새로고침").clicked() {
                    actions.push(AiAction::RefreshUsage);
                }
            });
            ui.separator();
        }

        // The conversation fills the screen; only the input area is reserved.
        let input_height = 118.0;
        let chat_height = (ui.available_height() - input_height).max(80.0);

        egui::ScrollArea::vertical()
            .id_salt("ai-chat")
            .auto_shrink([false, false])
            .max_height(chat_height)
            .show(ui, |ui| {
                if self.state.messages.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new("무엇을 들려드릴까요?").heading());
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("곡 이름, 분위기, 다운로드, 파일 정리까지 문장으로 말해보세요.")
                            .small()
                            .color(egui::Color32::GRAY),
                    );
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("이렇게 말해보세요")
                            .small()
                            .color(egui::Color32::GRAY),
                    );
                    for example in EXAMPLES {
                        let response = ui.add(
                            egui::Label::new(RichText::new(format!("· {example}")).small())
                                .wrap(),
                        );
                        if response.clicked() {
                            self.state.prompt_input = example.to_string();
                        }
                        response.on_hover_text("클릭하면 입력창에 복사됩니다");
                    }
                } else {
                    for message in self.state.messages.clone() {
                        match message.role {
                            ChatRole::User => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("▶ {}", message.text)).strong(),
                                    )
                                    .wrap(),
                                );
                            }
                            ChatRole::Assistant => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("AI · {}", message.text))
                                            .color(egui::Color32::GRAY),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                        ui.add_space(2.0);
                    }
                }
            });

        // Input box (Enter sends, Shift+Enter makes a new line).
        ui.add_space(4.0);
        let mut send = false;
        let output = egui::TextEdit::multiline(&mut self.state.prompt_input)
            .hint_text("무엇을 해드릴까요? (Enter 로 전송)")
            .desired_rows(2)
            .desired_width(ui.available_width())
            .show(ui);

        let enter = output
            .response
            .ctx
            .input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
        if enter {
            // egui already inserted the line break - take it away again.
            if self.state.prompt_input.ends_with('\n') {
                self.state.prompt_input.pop();
            }
            if self.state.prompt_input.ends_with('\r') {
                self.state.prompt_input.pop();
            }
            send = true;
        }

        ui.horizontal_wrapped(|ui| {
            if self.state.busy {
                if ui.button("취소").clicked() {
                    actions.push(AiAction::Cancel);
                }
            } else {
                if ui
                    .add_enabled(
                        !self.state.prompt_input.trim().is_empty(),
                        egui::Button::new("보내기"),
                    )
                    .clicked()
                {
                    send = true;
                }
            }
        });

        if send {
            let prompt = self.state.prompt_input.trim().to_string();
            if !prompt.is_empty() {
                self.state.prompt_input.clear();
                actions.push(AiAction::Send(prompt));
            }
        }

        // Status + usage in one line.
        let usage = self
            .usage_by_account
            .iter()
            .find(|(id, _)| *id == self.state.selected_account)
            .map(|(_, text)| {
                let mut short = text.replace("요청별 토큰만 집계됩니다", "");
                short = short.replace(" · ", " ");
                short.trim().to_string()
            });
        ui.add(
            egui::Label::new(RichText::new(self.state.status.clone()).small()).wrap(),
        );
        if let Some(usage) = usage {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("사용량 · {usage}"))
                        .small()
                        .color(egui::Color32::GRAY),
                )
                .wrap(),
            );
        }

        // A clean-up plan waits for the user's confirmation.
        if !self.state.pending_tidy.is_empty() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("정리 계획 {}개 준비됨", self.state.pending_tidy.len()))
                        .small(),
                );
                if ui.button("정리 적용").clicked() {
                    actions.push(AiAction::ApplyTidy);
                }
                if ui.button("취소").clicked() {
                    self.state.pending_tidy.clear();
                }
            });
        }

        actions
    }
}
