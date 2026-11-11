//! AI downloader tab: a small chat that turns a request into downloads.
//!
//! The user writes what they want in plain Korean ("J-POP 노래중 스파이에어 은혼
//! 노래 중복안되게 받아줘"), the provider turns it into a list of songs and the
//! app searches YouTube for every one of them.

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
    /// Maximum number of songs to fetch.
    pub limit: u32,
    pub selected_account: String,
    pub selected_model: String,
    pub status: String,
    pub busy: bool,
    pub last_picked: String,
    /// The conversation with the assistant.
    pub messages: Vec<ChatMessage>,
    /// Skip songs that are already in the music folder.
    pub skip_duplicates: bool,
}

impl Default for AiTabState {
    fn default() -> Self {
        Self {
            prompt_input: String::new(),
            limit: 5,
            selected_account: String::new(),
            selected_model: String::new(),
            status: "무엇을 찾아볼까요? 원하는 곡을 문장으로 적어주세요.".into(),
            busy: false,
            last_picked: String::new(),
            messages: Vec::new(),
            skip_duplicates: true,
        }
    }
}

pub enum AiAction {
    /// The user sent a request.
    Send(String),
    RefreshUsage,
}

pub struct AiTabView<'a> {
    pub state: &'a mut AiTabState,
    pub accounts: Vec<(String, String, bool)>,
    pub models: Vec<crate::providers::ModelInfo>,
    pub usage_by_account: &'a [(String, String)],
    /// Provider that is used automatically (the signed-in account).
    pub active_provider: String,
}

/// Example requests shown when the conversation is still empty.
const EXAMPLES: [&str; 3] = [
    "J-POP 노래중 스파이에어 은혼 노래 중복안되게 받아줘.",
    "아이유 밤편지 비슷한 느낌의 감성곡 5곡",
    "2020년 이후 밤길 드라이브에 어울리는 K-POP 곡",
];

impl AiTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<AiAction> {
        let mut actions = Vec::new();

        ui.heading("AI 다운로더");
        ui.add(
            egui::Label::new(
                RichText::new(
                    "원하는 곡을 문장으로 적으면 AI가 곡을 찾고, 중복 없이 자동으로 받아옵니다.",
                )
                .color(egui::Color32::GRAY),
            )
            .wrap(),
        );
        ui.separator();

        // Conversation.
        egui::ScrollArea::vertical()
            .id_salt("ai-chat")
            .auto_shrink([false, false])
            .max_height(150.0)
            .show(ui, |ui| {
                if self.state.messages.is_empty() {
                    ui.label(
                        RichText::new("예시 요청")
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

        // Input.
        ui.add_space(4.0);
        let mut send = false;
        let input = egui::TextEdit::multiline(&mut self.state.prompt_input)
            .hint_text(
                "예) J-POP 노래중 스파이에어 은혼 노래 중복안되게 받아줘.\nCtrl+Enter 로 전송",
            )
            .desired_rows(2)
            .desired_width(ui.available_width());
        let output = input.show(ui);
        // Ctrl+Enter sends the request.
        if output.response.ctx.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.ctrl) {
            send = true;
        }

        ui.horizontal_wrapped(|ui| {
            let label = if self.state.busy {
                "작업 중..."
            } else {
                "보내기"
            };
            if ui
                .add_enabled(
                    !self.state.busy && !self.state.prompt_input.trim().is_empty(),
                    egui::Button::new(label),
                )
                .clicked()
            {
                send = true;
            }
            ui.checkbox(&mut self.state.skip_duplicates, "중복 건너뛰기");
            ui.add_sized(
                [140.0, 18.0],
                egui::Slider::new(&mut self.state.limit, 1..=20).text("곡"),
            );
        });

        if send {
            let prompt = self.state.prompt_input.trim().to_string();
            if !prompt.is_empty() {
                self.state.prompt_input.clear();
                actions.push(AiAction::Send(prompt));
            }
        }

        // Account + model.
        if !self.accounts.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("계정");
                egui::ComboBox::from_id_salt("ai-account")
                    .width(200.0)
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

                ui.label("모델");
                egui::ComboBox::from_id_salt("ai-model")
                    .width(200.0)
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

            // Show which provider answers automatically.
            if !self.active_provider.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "AI가 자동으로 {}를 사용합니다 (로그인한 계정 기준)",
                        self.active_provider
                    ))
                    .small()
                    .color(egui::Color32::GRAY),
                );
            }
        }

        ui.separator();
        ui.add(egui::Label::new(RichText::new(self.state.status.clone())).wrap());

        if let Some((_, text)) = self
            .usage_by_account
            .iter()
            .find(|(id, _)| *id == self.state.selected_account)
        {
            ui.add(egui::Label::new(RichText::new(format!("사용량 · {text}"))).wrap());
        }

        if !self.state.last_picked.is_empty() {
            ui.label("최근 선택:");
            let url_w = ui.available_width();
            crate::ui::common::fixed_label(
                ui,
                url_w,
                20.0,
                RichText::new(&self.state.last_picked)
                    .monospace()
                    .color(egui::Color32::LIGHT_BLUE),
            );
        }

        actions
    }
}
