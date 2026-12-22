//! Settings tab: folders, dependencies, auto update and provider accounts.

use egui::RichText;

use crate::ui::common;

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

Gemini 는 요청별 토큰을 표시합니다.";

pub struct SettingsTabState {
    pub pending_login: Option<ProviderKind>,
    pub login_message: String,
    /// Text currently typed into the Gemini API key field.
    pub gemini_key_input: String,
    pub claude_key_input: String,
    /// Last probed state of the local AI music backends.
    pub music_status: Option<crate::music::MusicBackendStatus>,
    pub music_checking: bool,
    pub installing_music: bool,
    pub music_progress: String,
    pub music_message: String,
}

impl Default for SettingsTabState {
    fn default() -> Self {
        Self {
            pending_login: None,
            login_message: String::new(),
            gemini_key_input: String::new(),
            claude_key_input: String::new(),
            music_status: None,
            music_checking: false,
            installing_music: false,
            music_progress: String::new(),
            music_message: String::new(),
        }
    }
}

pub enum SettingsAction {
    /// Browser sign-in; the id names the signed-out account to sign in to again.
    Login(ProviderKind, Option<String>),
    ConnectKey(ProviderKind, String),
    Logout(String),
    Delete(String),
    SetDefault(String),
    SetModel(String, String),
    RefreshUsage(String),
    RefreshModels(String),
    ProbeModels(String),
    /// Re-check Google's account verification for a Gemini OAuth account.
    CheckGemini(String),
    CheckUpdate,
    RestartForUpdate,
    PickFolder(bool),
    /// Install / update `yt-dlp` or `ffmpeg`.
    InstallTool(&'static str),
    /// Toggle YouTube streaming playback.
    SetStreamMode(bool),
    /// Toggle SponsorBlock ad/sponsor skipping in streams.
    SetSkipSponsors(bool),
    /// Light (true) or dark (false) colours.
    SetLightTheme(bool),
    /// Music backend: "auto", "comfyui" or "ace".
    SetMusicBackend(String),
    /// Auto-install standalone ACE Music when missing.
    SetMusicAutoInstall(bool),
    /// Music backend fields changed: save them.
    MusicSettingsChanged,
    /// Probe ComfyUI and ACE Music again.
    CheckMusicStatus,
    /// Install standalone ACE Music.
    InstallAcemusic,
}

pub struct SettingsTabView<'a> {
    pub state: &'a mut SettingsTabState,
    pub accounts: &'a [ProviderAccount],
    pub default_account_id: &'a str,
    pub music_path: &'a mut String,
    pub video_path: &'a mut String,
    pub stream_mode: bool,
    pub skip_sponsors: bool,
    pub light_theme: bool,
    pub update_state: &'a UpdateState,
    pub models_by_account: &'a [(String, Vec<crate::providers::ModelInfo>)],
    pub usage_by_account: &'a [(String, String)],
    pub tool_status: &'a crate::deps::ToolStatus,
    pub installing: Option<&'a str>,
    pub music_backend: &'a mut String,
    pub comfyui_url: &'a mut String,
    pub comfyui_model: &'a mut String,
    pub acemusic_path: &'a mut String,
    pub music_auto_install: &'a mut bool,
}

impl SettingsTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<SettingsAction> {
        let mut actions = Vec::new();

        egui::ScrollArea::vertical()
            .id_salt("settings-page")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                common::page_header(ui, "설정", "계정, 화면, 재생, 저장 위치와 업데이트를 관리해요.");
                common::full_card(ui, |ui| self.show_appearance(ui, &mut actions));
                ui.add_space(10.0);
                common::full_card(ui, |ui| self.show_accounts(ui, &mut actions));
                ui.add_space(10.0);
                common::full_card(ui, |ui| self.show_playback(ui, &mut actions));
                ui.add_space(10.0);
                common::full_card(ui, |ui| self.show_ai_music(ui, &mut actions));
                ui.add_space(10.0);
                common::full_card(ui, |ui| self.show_folders(ui, &mut actions));
                ui.add_space(10.0);
                common::full_card(ui, |ui| self.show_download_tools(ui, &mut actions));
                ui.add_space(10.0);
                common::full_card(ui, |ui| self.show_update(ui, &mut actions));
                ui.add_space(16.0);
            });

        actions
    }

    /// Dark or light colours.
    fn show_appearance(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("화면 테마").size(15.0).strong().color(common::text_strong()));
                ui.label(
                    RichText::new("어두운 화면과 밝은 화면 중에 고를 수 있어요. 사이드바 아래 버튼으로도 바꿀 수 있어요.")
                        .size(12.0)
                        .color(common::muted()),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let selected = if self.light_theme { 1 } else { 0 };
                if let Some(i) = common::segmented(ui, &["🌙 다크", "☀ 라이트"], selected) {
                    actions.push(SettingsAction::SetLightTheme(i == 1));
                }
            });
        });
    }

    /// Download-and-play vs. direct YouTube streaming.
    fn show_playback(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        common::section_title(ui, "재생 방식", "");
        let stream_label = if self.skip_sponsors {
            "YouTube 바로 재생 (스트리밍 · 광고 자동 스킵)"
        } else {
            "YouTube 바로 재생 (스트리밍 · 광고 없음)"
        };
        if ui.radio(self.stream_mode, stream_label).clicked() {
            actions.push(SettingsAction::SetStreamMode(true));
        }
        let stream_help = if self.skip_sponsors {
            "곡을 저장하지 않고 YouTube 오디오를 바로 재생합니다. YouTube 웹 플레이어를 거치지 않아 YouTube 광고가 재생되지 않고, 영상 속 광고·스폰서 구간도 자동으로 건너뜁니다."
        } else {
            "곡을 저장하지 않고 YouTube 오디오를 바로 재생합니다. YouTube 웹 플레이어를 거치지 않아 YouTube 광고가 재생되지 않습니다."
        };
        ui.add(egui::Label::new(RichText::new(stream_help).small().color(common::muted())).wrap());
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            let mut skip = self.skip_sponsors;
            if ui
                .checkbox(
                    &mut skip,
                    "스트리밍 중 영상 속 광고·스폰서 구간 자동 스킵 (SponsorBlock)",
                )
                .on_hover_text(
                    "YouTube에서 바로 스트리밍하는 곡에 한해, 커뮤니티가 표시한 광고·스폰서·인트로 구간을 건너뜁니다. 끄면 원본 그대로 재생해요.",
                )
                .changed()
            {
                actions.push(SettingsAction::SetSkipSponsors(skip));
            }
        });
        ui.add_space(6.0);
        if ui
            .radio(!self.stream_mode, "다운로드 후 재생 (라이브러리에 저장)")
            .clicked()
        {
            actions.push(SettingsAction::SetStreamMode(false));
        }
        ui.add(
            egui::Label::new(
                RichText::new(
                    "다운로드 모드는 곡을 MP3로 저장해 라이브러리와 오프라인 재생에 사용합니다.",
                )
                .small()
                .color(common::muted()),
            )
            .wrap(),
        );
    }

    /// Local AI music generation backend selection and status.
    fn show_ai_music(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        common::section_title(
            ui,
            "AI 음악 생성",
            "채팅에서 \"노래 만들어줘\"라고 하면 로컬 AI가 곡을 만들고 다운로드 폴더에 자동 저장해요. \
             ComfyUI의 ACE Music 모델을 먼저 쓰고, ComfyUI를 쓸 수 없을 때만 ACE Music 단독 프로그램을 자동으로 설치해 이어서 만들어요.",
        );
        ui.horizontal_wrapped(|ui| {
            ui.label("백엔드");
            let selected = match self.music_backend.trim().to_ascii_lowercase().as_str() {
                "comfyui" => 1,
                "ace" => 2,
                _ => 0,
            };
            if let Some(i) =
                common::segmented(ui, &["자동", "ComfyUI", "ACE Music 단독"], selected)
            {
                let backend = match i {
                    0 => "auto",
                    1 => "comfyui",
                    _ => "ace",
                };
                actions.push(SettingsAction::SetMusicBackend(backend.to_string()));
            }
            if ui
                .add_enabled(!self.state.music_checking, egui::Button::new("상태 확인"))
                .clicked()
            {
                actions.push(SettingsAction::CheckMusicStatus);
            }
            if self.state.music_checking {
                ui.label(RichText::new("확인 중...").small().color(common::muted()));
            }
        });
        ui.add(
            egui::Label::new(
                RichText::new(
                    "ACE Music 단독 = ComfyUI와 별개로 실행하는 acemusic 프로그램입니다. \
                     ComfyUI 안의 ACE Music 모델은 '자동' 또는 'ComfyUI'를 선택하세요.",
                )
                .small()
                .color(common::muted()),
            )
            .wrap(),
        );

        if let Some(status) = self.state.music_status.clone() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if status.comfyui_ready {
                    common::badge(ui, "ComfyUI(ACE Music) 준비됨", common::ok_color());
                } else {
                    common::badge(ui, "ComfyUI 사용 불가", common::muted());
                }
                if status.ace_service.is_some() {
                    common::badge(ui, "ACE Music 단독 실행 중", common::ok_color());
                } else if status.ace_exe.is_some() {
                    common::badge(ui, "ACE Music 단독 설치됨", common::ok_color());
                } else {
                    common::badge(ui, "ACE Music 단독 없음", common::muted());
                }
            });
            let summary_color = if status.selected == "none" {
                common::warn_color()
            } else {
                common::subtle()
            };
            ui.add(
                egui::Label::new(
                    RichText::new(status.summary.clone())
                        .small()
                        .color(summary_color),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(format!("ComfyUI: {}", status.comfyui_detail))
                        .small()
                        .color(common::muted()),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(format!("ACE Music 단독: {}", status.ace_detail))
                        .small()
                        .color(common::muted()),
                )
                .wrap(),
            );
        }

        ui.add_space(6.0);
        let mut auto_install = *self.music_auto_install;
        if ui
            .checkbox(
                &mut auto_install,
                "ACE Music 단독 프로그램이 없으면 자동으로 설치 (ComfyUI를 쓸 수 없을 때)",
            )
            .on_hover_text(
                "처음 한 번은 ACE Music 단독 프로그램과 모델을 내려받아 앱 도구 폴더에 설치합니다. \
                 ComfyUI가 이미 ACE Music 모델을 제공하면 설치하지 않아요.",
            )
            .changed()
        {
            actions.push(SettingsAction::SetMusicAutoInstall(auto_install));
        }

        egui::CollapsingHeader::new("백엔드 상세 설정")
            .default_open(false)
            .show(ui, |ui| {
                let mut changed = false;
                ui.horizontal(|ui| {
                    ui.label("ComfyUI 주소");
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut *self.comfyui_url)
                                .hint_text("http://127.0.0.1:8188")
                                .desired_width(ui.available_width().max(120.0)),
                        )
                        .changed();
                });
                ui.horizontal(|ui| {
                    ui.label("ComfyUI 모델");
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut *self.comfyui_model)
                                .hint_text("ace_music_v1_flash_int8_convrot.safetensors")
                                .desired_width(ui.available_width().max(120.0)),
                        )
                        .changed();
                });
                ui.horizontal(|ui| {
                    ui.label("ACE Music 단독 경로");
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut *self.acemusic_path)
                                .hint_text("acemusic.exe 또는 폴더 (비워두면 자동으로 찾기)")
                                .desired_width(ui.available_width().max(120.0)),
                        )
                        .changed();
                });
                if changed {
                    actions.push(SettingsAction::MusicSettingsChanged);
                }
            });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let busy = self.state.installing_music;
            let installed = self
                .state
                .music_status
                .as_ref()
                .map(|s| s.ace_exe.is_some() || s.ace_service.is_some())
                .unwrap_or(false);
            let label = if busy {
                "ACE Music 단독 설치 중..."
            } else if installed {
                "ACE Music 단독 다시 설치/업데이트"
            } else {
                "ACE Music 단독 지금 설치"
            };
            if ui
                .add_enabled(!busy, common::primary_button(label))
                .on_hover_text(
                    "공식 ACE Music 단독 설치 스크립트로 앱 도구 폴더에 설치합니다. \
                     ComfyUI가 이미 ACE Music 모델을 제공하면 이 설치는 필요 없어요. \
                     처음에는 모델 다운로드로 시간이 걸려요.",
                )
                .clicked()
            {
                actions.push(SettingsAction::InstallAcemusic);
            }
            if let Some(status) = &self.state.music_status {
                if status.will_install() && !busy {
                    ui.label(
                        RichText::new("처음 생성할 때 자동으로 설치됩니다.")
                            .small()
                            .color(common::muted()),
                    );
                }
            }
        });
        if self.state.installing_music && !self.state.music_progress.is_empty() {
            ui.add(
                egui::Label::new(RichText::new(self.state.music_progress.clone()).small()).wrap(),
            );
        }
        if !self.state.music_message.is_empty() {
            ui.add(
                egui::Label::new(RichText::new(self.state.music_message.clone()).small()).wrap(),
            );
        }
    }

    /// One card per account — never breaks, no matter how long the text is.
    fn show_accounts(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        let google_login = crate::providers::gemini::has_login_client();
        common::section_title(
            ui,
            "AI 계정",
            if google_login {
                "Google·ChatGPT 로그인, Claude Code, API 키로 연결해요. 연결하면 모델을 고를 수 있어요."
            } else {
                "ChatGPT 로그인, Claude Code, API 키로 연결해요. 연결하면 모델을 고를 수 있어요."
            },
        );

        if self.accounts.is_empty() {
            ui.label(
                RichText::new("연결된 계정이 없습니다. 아래에서 연결해 주세요.")
                    .color(common::muted()),
            );
        }

        for account in self.accounts.to_vec() {
            self.show_account_card(ui, &account, actions);
        }

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for kind in ProviderKind::login_choices() {
                let label = match (self.state.pending_login, kind) {
                    (Some(k), _) if k == kind => format!("{} 로그인 중...", kind.label()),
                    // OpenAI asks for its "Continue with ChatGPT" wording.
                    (_, ProviderKind::Codex) => "ChatGPT로 계속하기 (Codex)".into(),
                    (_, ProviderKind::Claude) => "설치된 Claude Code로 연결 (구독)".into(),
                    _ => format!("{} 로그인", kind.label()),
                };
                let busy = self.state.pending_login.is_some();
                if ui
                    .add_enabled(!busy, egui::Button::new(label))
                    .on_hover_text(match kind {
                        ProviderKind::Claude => "이 PC의 Claude Code에 질문을 넘기고, 거기 로그인된 구독을 씁니다",
                        _ => "브라우저에서 로그인합니다",
                    })
                    .clicked()
                {
                    actions.push(SettingsAction::Login(kind, None));
                }
            }
        });

        // Free AI Studio API key. This is the reliable free path when Google
        // asks the account for verification or retires the OAuth login.
        ui.add_space(6.0);
        let key_should_open = self.accounts.is_empty()
            || self
                .accounts
                .iter()
                .any(|a| a.kind == "gemini" && !a.notice.is_empty());
        egui::CollapsingHeader::new("Gemini API 키로 연결 (무료)")
            .default_open(key_should_open)
            .show(ui, |ui| {
                let intro = if google_login {
                    "Google 로그인이 '계정 확인 필요'로 막히면 무료 API 키로 바로 쓸 수 있어요. \
                     AI Studio 키는 결제 없이 무료 한도로 동작합니다."
                } else {
                    "AI Studio 키는 결제 없이 무료 한도로 동작합니다."
                };
                let steps = "1. 아래 '무료 키 발급'을 누르고 Google 계정으로 로그인\n\
                             2. 'Create API key'를 눌러 키 만들기\n\
                             3. AIza... 로 시작하는 키를 복사해 아래에 붙여넣기";
                let input = &mut self.state.gemini_key_input;
                if key_form(ui, intro, steps, input, "AIza...", "무료 키 발급", "https://aistudio.google.com/apikey") {
                    actions.push(SettingsAction::ConnectKey(ProviderKind::Gemini, input.trim().into()));
                }
            });
        egui::CollapsingHeader::new("Claude API 키로 연결 (유료)")
            .default_open(false)
            .show(ui, |ui| {
                let intro = "구독 없이 API 키로 쓰는 방법이에요. 쓴 만큼 요금이 나갑니다.";
                let steps = "1. 아래 '키 만들기'를 누르고 Claude Console에 로그인\n\
                             2. 결제 수단이나 크레딧을 등록하고 키 만들기\n\
                             3. sk-ant-... 로 시작하는 키를 복사해 아래에 붙여넣기";
                let input = &mut self.state.claude_key_input;
                if key_form(ui, intro, steps, input, "sk-ant-...", "키 만들기", "https://platform.claude.com/settings/keys") {
                    actions.push(SettingsAction::ConnectKey(ProviderKind::Claude, input.trim().into()));
                }
            });

        if !self.state.login_message.is_empty() {
            ui.add(egui::Label::new(RichText::new(&self.state.login_message)).wrap());
        }
    }

    fn show_account_card(
        &mut self,
        ui: &mut egui::Ui,
        account: &ProviderAccount,
        actions: &mut Vec<SettingsAction>,
    ) {
        let logged = account.is_logged_in();
        let is_default = self.default_account_id == account.id;
        let kind_label = ProviderKind::from_slug(&account.kind)
            .map(|k| k.label().to_string())
            .unwrap_or_else(|| account.kind.clone());

        egui::Frame::none()
            .inner_margin(12.0)
            .rounding(10.0)
            .fill(ui.visuals().faint_bg_color)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // Title row: name (truncated) + status badge.
                ui.horizontal(|ui| {
                    let name = RichText::new(&account.name).strong();
                    let name_w = name_width(ui);
                    common::fixed_label(ui, name_w, 20.0, name)
                        .on_hover_text(&account.name);

                    if is_default {
                        common::badge(ui, "기본", common::accent());
                    } else {
                        common::badge(ui, kind_label.clone(), common::muted());
                    }
                    if logged {
                        common::badge(ui, "로그인됨", common::ok_color());
                    } else {
                        common::badge(ui, "로그인 필요", common::warn_color());
                    }
                });

                // Google-side problem: show what to do and the link Google
                // provides (usually the account verification page).
                if !account.notice.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&account.notice)
                                    .small()
                                    .color(common::warn_color()),
                            )
                            .wrap(),
                        );
                        if !account.notice_url.is_empty()
                            && ui.button("계정 확인하기").clicked()
                        {
                            let _ = open::that(&account.notice_url);
                        }
                    });
                }

                // Model row.
                ui.horizontal_wrapped(|ui| {
                    ui.label("모델");
                    let models = self
                        .models_by_account
                        .iter()
                        .find(|(id, _)| *id == account.id)
                        .map(|(_, list)| list.clone())
                        .unwrap_or_default();

                    if models.is_empty() {
                        let (text, color) = if logged {
                            (
                                "불러오기 실패",
                                common::warn_color(),
                            )
                        } else {
                            ("-", common::muted())
                        };
                        ui.label(RichText::new(text).color(color)).on_hover_text(
                            "모델 목록을 가져오지 못했습니다. 로그인 상태를 확인해주세요.",
                        );
                    } else {
                        let mut selected_model = account.model.clone();
                        egui::ComboBox::from_id_salt(("model", account.id.clone()))
                            .width(230.0)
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
                                            common::ok_color()
                                        }
                                        crate::providers::ModelStatus::Unsupported => {
                                            common::err_color()
                                        }
                                        crate::providers::ModelStatus::Unknown => {
                                            common::muted()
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
                });

                // Usage row.
                let usage_text = self
                    .usage_by_account
                    .iter()
                    .find(|(id, _)| *id == account.id)
                    .map(|(_, text)| text.clone())
                    .unwrap_or_else(|| {
                        if logged {
                            "조회 안 함".to_string()
                        } else {
                            "-".to_string()
                        }
                    });
                let usage_w = (ui.available_width() - 80.0).max(100.0);
                ui.horizontal(|ui| {
                    ui.label("사용량");
                    common::fixed_label(ui, usage_w, 20.0, RichText::new(usage_text))
                        .on_hover_text(USAGE_HELP);
                });

                // Action buttons: wrapped so they never disappear.
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if logged {
                        if account.kind == "codex" {
                            if ui.button("사용량 관리").clicked() {
                                let _ = open::that(crate::providers::codex::USAGE_URL);
                            }
                        } else if ui.button("사용량").clicked() {
                            actions.push(SettingsAction::RefreshUsage(account.id.clone()));
                        }
                        if !account.notice.is_empty() && ui.button("다시 확인").clicked() {
                            actions.push(SettingsAction::CheckGemini(account.id.clone()));
                        }
                        if ui.button("모델 새로고침").clicked() {
                            actions.push(SettingsAction::RefreshModels(account.id.clone()));
                        }
                        if ui.button("사용 가능 확인").clicked() {
                            actions.push(SettingsAction::ProbeModels(account.id.clone()));
                        }
                        // Only tokens this app holds can be signed out; the rest is removed with 삭제.
                        let has_session =
                            !account.access_token.is_empty() || !account.refresh_token.is_empty();
                        if has_session && ui.button("로그아웃").clicked() {
                            actions.push(SettingsAction::Logout(account.id.clone()));
                        }
                    } else if ui.button("로그인").clicked() {
                        let kind = ProviderKind::from_slug(&account.kind)
                            .unwrap_or(ProviderKind::Gemini);
                        actions.push(SettingsAction::Login(kind, Some(account.id.clone())));
                    }
                    if !is_default && logged && ui.button("기본으로").clicked() {
                        actions.push(SettingsAction::SetDefault(account.id.clone()));
                    }
                    if ui.button("삭제").clicked() {
                        actions.push(SettingsAction::Delete(account.id.clone()));
                    }
                });
            });
    }

    fn show_folders(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        common::section_title(ui, "저장 위치", "받은 음악과 동영상이 저장되는 폴더예요.");
        ui.horizontal(|ui| {
            ui.label("음악 폴더");
            ui.add(
                egui::TextEdit::singleline(self.music_path)
                    .desired_width(ui.available_width() - 130.0),
            );
            if ui.button("선택").clicked() {
                actions.push(SettingsAction::PickFolder(true));
            }
        });
        ui.horizontal(|ui| {
            ui.label("영상 폴더");
            ui.add(
                egui::TextEdit::singleline(self.video_path)
                    .desired_width(ui.available_width() - 130.0),
            );
            if ui.button("선택").clicked() {
                actions.push(SettingsAction::PickFolder(false));
            }
        });
    }

    fn show_download_tools(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        common::section_title(
            ui,
            "다운로드 도구",
            "YouTube에서 받고 MP3로 바꿀 때 써요. 없으면 버튼으로 설치하세요.",
        );
        ui.horizontal_wrapped(|ui| {
            match &self.tool_status.ytdlp_version {
                Some(version) if self.tool_status.ytdlp_outdated => {
                    common::badge(ui, format!("yt-dlp {version} · 오래됨"), common::warn_color());
                }
                Some(version) => {
                    common::badge(ui, format!("yt-dlp {version} · 설치됨"), common::ok_color());
                }
                None => {
                    common::badge(ui, "yt-dlp 없음", common::err_color());
                }
            }
            match &self.tool_status.ffmpeg_version {
                Some(version) => {
                    common::badge(ui, format!("ffmpeg {version} · 설치됨"), common::ok_color());
                }
                None => {
                    common::badge(ui, "ffmpeg 없음", common::warn_color());
                }
            }
            ui.add_space(6.0);

            let busy = self.installing.is_some();
            let ytdlp_label = match &self.tool_status.ytdlp_version {
                Some(_) => "yt-dlp 업데이트",
                None => "yt-dlp 설치",
            };
            if ui
                .add_enabled(!busy, egui::Button::new(ytdlp_label))
                .clicked()
            {
                actions.push(SettingsAction::InstallTool("yt-dlp"));
            }
            if ui
                .add_enabled(!busy, egui::Button::new("ffmpeg 설치"))
                .clicked()
            {
                actions.push(SettingsAction::InstallTool("ffmpeg"));
            }
            if let Some(what) = self.installing {
                ui.label(RichText::new(format!("{what} 설치 중...")).small());
            }
        });
    }

    fn show_update(&mut self, ui: &mut egui::Ui, actions: &mut Vec<SettingsAction>) {
        common::section_title(ui, "앱 업데이트", "");
        ui.horizontal_wrapped(|ui| {
            common::badge(
                ui,
                format!("현재 v{}", self.update_state.current_version),
                common::subtle(),
            );
            if self.update_state.checking {
                common::badge(ui, "최신 버전 확인 중", common::muted());
            } else if self.update_state.latest_version.is_empty() {
                // Nothing known: the message below says why.
            } else if self.update_state.latest_version != self.update_state.current_version {
                common::badge(
                    ui,
                    format!("새 버전 {}", self.update_state.latest_version),
                    common::accent(),
                );
            } else {
                common::badge(ui, "최신 버전이에요", common::ok_color());
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if self.update_state.ready.is_some() {
                if ui.add(common::primary_button("다시 시작해서 업데이트")).clicked() {
                    actions.push(SettingsAction::RestartForUpdate);
                }
            } else if ui
                .add_enabled(!self.update_state.checking, egui::Button::new("업데이트 확인"))
                .clicked()
            {
                actions.push(SettingsAction::CheckUpdate);
            }
        });

        if !self.update_state.message.is_empty() {
            ui.add(egui::Label::new(RichText::new(&self.update_state.message)).wrap());
        }
        if !self.update_state.error.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new(&self.update_state.error).color(common::err_color()),
                )
                .wrap(),
            );
        }
        if !self.update_state.release_url.is_empty() {
            ui.hyperlink_to("릴리스 보기", &self.update_state.release_url);
        }
    }
}

/// Width for the account name label.
fn name_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() * 0.45).clamp(120.0, 420.0)
}

/// Explanation, key field and buttons. Returns true when the user connects.
fn key_form(
    ui: &mut egui::Ui,
    intro: &str,
    steps: &str,
    input: &mut String,
    hint: &str,
    issue: &str,
    issue_url: &str,
) -> bool {
    for text in [intro, steps] {
        ui.add(egui::Label::new(RichText::new(text).small().color(common::muted())).wrap());
    }
    // Full-width key field on its own row.
    ui.add(
        egui::TextEdit::singleline(input)
            .password(true)
            .hint_text(hint)
            .desired_width(ui.available_width().max(120.0)),
    );
    // Buttons below the field, wrapped so they never leave the window.
    ui.horizontal_wrapped(|ui| {
        let ready = !input.trim().is_empty();
        let connect = ui
            .add_enabled(ready, egui::Button::new("API 키로 연결"))
            .clicked();
        if ui.button(issue).clicked() {
            let _ = open::that(issue_url);
        }
        connect
    })
    .inner
}
