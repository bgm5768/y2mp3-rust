//! Settings tab: folders, dependencies, auto update and provider accounts.

use egui::RichText;

use crate::providers::ProviderKind;
use crate::settings::ProviderAccount;
use crate::updater::UpdateState;

/// Tooltip explaining what the usage column means.
const USAGE_HELP: &str = "\
사용량 안내

• 사용률(%) : 해당 구독 한도(5시간 창 / 주간 창 등)를 얼마나 소모했는지
• 초기화    : 한도가 다시 초기화될 때까지 남은 시간
• 토큰      : 마지막 요청에서 사용한 입력·출력 토큰 수
• 플랜      : 현재 구독 등급 (free / plus / pro ...)

Codex(ChatGPT) 는 구독 사용량을 %로, Gemini/Claude 는 요청별 토큰을 표시합니다.";

pub struct SettingsTabState {
    pub pending_login: Option<ProviderKind>,
    pub login_message: String,
}

impl Default for SettingsTabState {
    fn default() -> Self {
        Self {
            pending_login: None,
            login_message: String::new(),
        }
    }
}

pub enum SettingsAction {
    Login(ProviderKind),
    Logout(String),
    Delete(String),
    SetDefault(String),
    SetModel(String, String),
    RefreshUsage(String),
    RefreshModels(String),
    ProbeModels(String),
    CheckUpdate,
    ApplyUpdate,
    PickFolder(bool),
}

pub struct SettingsTabView<'a> {
    pub state: &'a mut SettingsTabState,
    pub accounts: &'a [ProviderAccount],
    pub default_account_id: &'a str,
    pub music_path: &'a mut String,
    pub video_path: &'a mut String,
    pub auto_update: &'a mut bool,
    pub update_state: &'a UpdateState,
    pub models_by_account: &'a [(String, Vec<crate::providers::ModelInfo>)],
    pub usage_by_account: &'a [(String, String)],
}

impl SettingsTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<SettingsAction> {
        let mut actions = Vec::new();

        ui.heading("설정");
        ui.separator();

        self.show_accounts(ui, &mut actions);
        ui.separator();
        self.show_folders(ui, &mut actions);
        ui.separator();
        self.show_update(ui, &mut actions);

        actions
    }

    fn show_accounts(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        ui.label(RichText::new("AI 계정").strong());
        ui.label(
            RichText::new("브라우저 로그인만으로 연결할 수 있습니다. 연결 후 사용량과 모델을 선택할 수 있습니다.")
                .color(egui::Color32::GRAY),
        );

        egui::Grid::new("provider-accounts")
            .striped(true)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.heading("이름");
                ui.heading("종류");
                ui.heading("상태");
                ui.heading("모델");
                ui.heading("사용량");
                ui.end_row();

                let accounts = self.accounts.to_vec();
                for account in accounts.iter() {
                    let is_default = self.default_account_id == account.id;
                    let logged = account.is_logged_in();

                    ui.label(RichText::new(&account.name).strong());
                    ui.label(
                        ProviderKind::from_slug(&account.kind)
                            .map(|k| k.label().to_string())
                            .unwrap_or_else(|| account.kind.clone()),
                    );
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if logged { "로그인됨" } else { "로그인 필요" })
                                .color(if logged {
                                    crate::ui::common::ok_color()
                                } else {
                                    crate::ui::common::warn_color()
                                }),
                        );
                        if is_default {
                            ui.label(RichText::new("(기본)").color(crate::ui::common::accent()));
                        }
                    });

                    // Model picker
                    let models = self
                        .models_by_account
                        .iter()
                        .find(|(id, _)| *id == account.id)
                        .map(|(_, list)| list.clone())
                        .unwrap_or_default();
                    if models.is_empty() {
                        ui.label(
                            RichText::new("불러오기 실패")
                                .color(crate::ui::common::warn_color()),
                        )
                        .on_hover_text(
                            "모델 목록을 가져오지 못했습니다. 로그아웃 후 다시 로그인해주세요.",
                        );
                    } else {
                        let mut selected_model = account.model.clone();
                        egui::ComboBox::from_id_salt(("model", account.id.clone()))
                            .width(220.0)
                            .selected_text(
                                models
                                    .iter()
                                    .find(|m| m.id == account.model)
                                    .map(|m| format!("{}{}", m.label, m.status.label()))
                                    .unwrap_or_else(|| account.model.clone()),
                            )
                            .show_ui(ui, |ui| {
                                for model in &models {
                                    let color = match model.status {
                                        crate::providers::ModelStatus::Works => {
                                            crate::ui::common::ok_color()
                                        }
                                        crate::providers::ModelStatus::Unsupported => {
                                            crate::ui::common::err_color()
                                        }
                                        crate::providers::ModelStatus::Unknown => {
                                            egui::Color32::GRAY
                                        }
                                    };
                                    ui.horizontal(|ui| {
                                        ui.selectable_value(
                                            &mut selected_model,
                                            model.id.clone(),
                                            model.label.clone(),
                                        );
                                        ui.colored_label(color, model.status.label());
                                    });
                                }
                            });
                        if selected_model != account.model {
                            actions.push(SettingsAction::SetModel(
                                account.id.clone(),
                                selected_model,
                            ));
                        }
                    }

                    let usage_text = self
                        .usage_by_account
                        .iter()
                        .find(|(id, _)| *id == account.id)
                        .map(|(_, text)| text.clone())
                        .unwrap_or_else(|| {
                            if logged {
                                "조회 안 함 (사용량 버튼을 누르세요)".to_string()
                            } else {
                                "-".to_string()
                            }
                        });
                    ui.label(usage_text)
                        .on_hover_text(USAGE_HELP);

                    ui.horizontal(|ui| {
                        if logged {
                            if ui.button("사용량").clicked() {
                                actions.push(SettingsAction::RefreshUsage(account.id.clone()));
                            }
                            if ui.button("모델 새로고침").clicked() {
                                actions.push(SettingsAction::RefreshModels(account.id.clone()));
                            }
                            if ui.button("사용 가능 확인").clicked() {
                                actions.push(SettingsAction::ProbeModels(account.id.clone()));
                            }
                            if ui.button("로그아웃").clicked() {
                                actions.push(SettingsAction::Logout(account.id.clone()));
                            }
                        } else if ui.button("로그인").clicked() {
                            actions.push(SettingsAction::Login(
                                ProviderKind::from_slug(&account.kind)
                                    .unwrap_or(ProviderKind::Gemini),
                            ));
                        }
                        if ui.button("삭제").clicked() {
                            actions.push(SettingsAction::Delete(account.id.clone()));
                        }
                        if !is_default && logged && ui.button("기본으로").clicked() {
                            actions.push(SettingsAction::SetDefault(account.id.clone()));
                        }
                    });
                    ui.end_row();
                }
            });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for kind in ProviderKind::all() {
                let label = match self.state.pending_login {
                    Some(k) if k == kind => format!("{} 로그인 중...", kind.label()),
                    _ => format!("{} 로그인", kind.label()),
                };
                let busy = self.state.pending_login.is_some();
                if ui
                    .add_enabled(!busy, egui::Button::new(label))
                    .on_hover_text("브라우저에서 로그인합니다")
                    .clicked()
                {
                    actions.push(SettingsAction::Login(kind));
                }
            }
        });

        if !self.state.login_message.is_empty() {
            ui.label(RichText::new(&self.state.login_message));
        }
    }

    fn show_folders(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        ui.label(RichText::new("저장 위치").strong());
        ui.horizontal(|ui| {
            ui.label("음악 폴더");
            ui.text_edit_singleline(self.music_path);
            if ui.button("선택").clicked() {
                actions.push(SettingsAction::PickFolder(true));
            }
        });
        ui.horizontal(|ui| {
            ui.label("영상 폴더");
            ui.text_edit_singleline(self.video_path);
            if ui.button("선택").clicked() {
                actions.push(SettingsAction::PickFolder(false));
            }
        });
    }

    fn show_update(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        ui.label(RichText::new("앱 업데이트").strong());
        ui.horizontal(|ui| {
            ui.label("현재 버전");
            ui.label(RichText::new(&self.update_state.current_version).monospace());
            ui.label("최신 버전");
            let latest = if self.update_state.latest_version.is_empty() {
                "확인 중".to_string()
            } else {
                self.update_state.latest_version.clone()
            };
            ui.label(RichText::new(latest).monospace());
            ui.checkbox(self.auto_update, "시작 시 자동 업데이트 확인");
            if ui.button("업데이트 확인").clicked() {
                actions.push(SettingsAction::CheckUpdate);
            }
        });
        if !self.update_state.message.is_empty() {
            ui.label(RichText::new(&self.update_state.message));
        }
        if !self.update_state.error.is_empty() {
            ui.label(
                RichText::new(&self.update_state.error).color(crate::ui::common::err_color()),
            );
        }
        if !self.update_state.release_url.is_empty() {
            ui.hyperlink_to("릴리스 보기", &self.update_state.release_url);
        }
        if self.update_state.update_available && self.update_state.asset.is_some() {
            if ui.button("새 버전 설치 후 재시작").clicked() {
                actions.push(SettingsAction::ApplyUpdate);
            }
        }
    }
}
