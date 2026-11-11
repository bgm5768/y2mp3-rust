//! AI downloader tab: keyword -> provider picks a song -> auto download.

use egui::RichText;

use crate::providers::ProviderKind;

pub struct AiTabState {
    pub keyword: String,
    pub limit: u32,
    pub selected_account: String,
    pub selected_model: String,
    pub status: String,
    pub busy: bool,
    pub last_picked: String,
}

impl Default for AiTabState {
    fn default() -> Self {
        Self {
            keyword: String::new(),
            limit: 5,
            selected_account: String::new(),
            selected_model: String::new(),
            status: "Gemini 이 직접 노래를 선택하고 URL을 알려주면 자동으로 다운로드합니다.".into(),
            busy: false,
            last_picked: String::new(),
        }
    }
}

pub enum AiAction {
    Search(String, u32),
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

impl AiTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<AiAction> {
        let mut actions = Vec::new();

        ui.heading("AI 다운로더");
        ui.add(
            egui::Label::new(
                RichText::new(
                    "키워드를 입력하면 AI(Gemini / Codex / Claude)가 직접 노래를 골라 URL을 알려주고, 자동으로 다운로드합니다.",
                )
                .color(egui::Color32::GRAY),
            )
            .wrap(),
        );
        ui.separator();

        // Keyword row: the button comes first so it is never pushed out.
        ui.horizontal(|ui| {
            let has_account = !self.accounts.is_empty();
            let enabled = has_account && !self.state.busy && !self.state.keyword.trim().is_empty();
            let label = if self.state.busy {
                "AI 검색 중..."
            } else if !has_account {
                "먼저 로그인해주세요"
            } else {
                "AI가 찾아서 자동 다운로드"
            };
            if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                actions.push(AiAction::Search(
                    self.state.keyword.trim().to_string(),
                    self.state.limit,
                ));
            }

            ui.label("키워드");
            ui.add(
                egui::TextEdit::singleline(&mut self.state.keyword)
                    .hint_text("아이유 밤편지, NewJeans, Oasis 곡")
                    .desired_width((ui.available_width() * 0.4).clamp(140.0, 420.0)),
            );
            ui.label("개수");
            ui.add_sized(
                [120.0, 20.0],
                egui::Slider::new(&mut self.state.limit, 1..=20).text("곡"),
            );
        });

        // Account + model row.
        if !self.accounts.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("계정");
                egui::ComboBox::from_id_salt("ai-account")
                    .width(230.0)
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
                    .width(230.0)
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
            ui.label("선택된 URL:");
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

        ui.add_space(6.0);
        ui.separator();
        ui.label(RichText::new("연결된 AI 계정").strong());
        if self.accounts.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new("설정 탭에서 Gemini / Codex / Claude 로그인을 진행해주세요.")
                        .color(egui::Color32::GRAY),
                )
                .wrap(),
            );
        } else {
            egui::ScrollArea::vertical()
                .id_salt("ai-accounts")
                .max_height(180.0)
                .show(ui, |ui| {
                    egui::Grid::new("ai-accounts-grid")
                        .striped(true)
                        .show(ui, |ui| {
                            ui.heading("이름");
                            ui.heading("종류");
                            ui.heading("상태");
                            ui.end_row();

                            for (_, name, logged) in &self.accounts {
                                crate::ui::common::fixed_label(ui, 220.0, 18.0, RichText::new(name));
                                ui.label(
                                    ProviderKind::all()
                                        .iter()
                                        .find(|k| name.starts_with(k.label()))
                                        .map(|k| k.label())
                                        .unwrap_or("AI"),
                                );
                                ui.label(if *logged { "로그인됨" } else { "로그인 필요" });
                                ui.end_row();
                            }
                        });
                });
        }

        actions
    }
}
