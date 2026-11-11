//! Convert tab: URL input, download queue and progress.

use egui::RichText;

use crate::converter::{self, Job, JobMode, JobOptions, JobStatus};

pub struct ConvertTabState {
    pub input: String,
    pub mode: JobMode,
    pub quality: String,
    pub format: String,
    pub video_quality: String,
    pub video_format: String,
    pub last_analysis: String,
}

impl Default for ConvertTabState {
    fn default() -> Self {
        Self {
            input: String::new(),
            mode: JobMode::Audio,
            quality: "192".into(),
            format: "mp3".into(),
            video_quality: "best".into(),
            video_format: "mp4".into(),
            last_analysis: String::new(),
        }
    }
}

/// Actions the tab wants the app to perform.
pub enum ConvertAction {
    Convert(Vec<String>, JobMode),
    Cancel(usize),
    Clear,
    /// Install / update `yt-dlp` or `ffmpeg`.
    InstallTool(&'static str),
}

pub struct ConvertTabView<'a> {
    pub state: &'a mut ConvertTabState,
    pub jobs: &'a [Job],
    pub deps_ready: bool,
    pub tool_status: &'a crate::deps::ToolStatus,
    pub installing: Option<&'a str>,
}

impl ConvertTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<ConvertAction> {
        let mut actions = Vec::new();

        ui.heading("변환");
        ui.add(
            egui::Label::new(
                RichText::new(
                    "YouTube, Instagram, TikTok, Douyin, Xiaohongshu 주소를 넣으면 자동으로 다운로드·변환합니다.",
                )
                .color(egui::Color32::GRAY),
            )
            .wrap(),
        );
        ui.separator();

        ui.horizontal(|ui| {
            let audio = ui.selectable_label(self.state.mode == JobMode::Audio, "MP3 변환");
            let video = ui.selectable_label(self.state.mode == JobMode::Video, "동영상 다운로드");
            if audio.clicked() {
                self.state.mode = JobMode::Audio;
            }
            if video.clicked() {
                self.state.mode = JobMode::Video;
            }
        });

        egui::TextEdit::multiline(&mut self.state.input)
            .hint_text("https://www.youtube.com/watch?v=...\n여러 개는 줄바꿈으로 구분")
            .desired_rows(4)
            .desired_width(ui.available_width())
            .show(ui);

        ui.horizontal_wrapped(|ui| {
            if self.state.mode == JobMode::Audio {
                egui::ComboBox::from_label("음질")
                    .selected_text(format!("{} kbps", self.state.quality))
                    .show_ui(ui, |ui| {
                        for q in ["320", "256", "192", "128", "96"] {
                            ui.selectable_value(
                                &mut self.state.quality,
                                q.to_string(),
                                format!("{q} kbps"),
                            );
                        }
                    });
                egui::ComboBox::from_label("출력 형식")
                    .selected_text(self.state.format.clone())
                    .show_ui(ui, |ui| {
                        for f in ["mp3", "m4a", "wav", "flac"] {
                            ui.selectable_value(
                                &mut self.state.format,
                                f.to_string(),
                                f.to_uppercase(),
                            );
                        }
                    });
            } else {
                egui::ComboBox::from_label("영상 화질")
                    .selected_text(self.state.video_quality.clone())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.state.video_quality,
                            "best".to_string(),
                            "가장 높은 품질",
                        );
                        for q in ["1080", "720", "480"] {
                            ui.selectable_value(
                                &mut self.state.video_quality,
                                q.to_string(),
                                format!("{q}p 이하"),
                            );
                        }
                    });
                egui::ComboBox::from_label("영상 형식")
                    .selected_text(self.state.video_format.clone())
                    .show_ui(ui, |ui| {
                        for f in ["mp4", "mkv", "webm"] {
                            ui.selectable_value(
                                &mut self.state.video_format,
                                f.to_string(),
                                f.to_uppercase(),
                            );
                        }
                    });
            }
        });

        ui.horizontal(|ui| {
            let (valid, invalid, duplicates) = converter::analyze_input(&self.state.input);
            let mut summary = format!("유효 URL {}개", valid.len());
            if duplicates > 0 {
                summary.push_str(&format!(" · 중복 {}개 제외", duplicates));
            }
            if !invalid.is_empty() {
                summary.push_str(&format!(" · 잘못된 URL {}개", invalid.len()));
            }

            // Button first so it can never be pushed out of the window.
            let enabled = !valid.is_empty() && self.deps_ready;
            let label = if !self.deps_ready {
                "필수 도구 설치 필요"
            } else if valid.is_empty() {
                "URL을 입력해주세요"
            } else {
                self.state.mode.label()
            };
            if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                actions.push(ConvertAction::Convert(valid, self.state.mode));
            }

            ui.add(egui::Label::new(summary.clone()));
            self.state.last_analysis = summary;
        });

        ui.separator();

        // Download tools: yt-dlp / ffmpeg with a one-click install.
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("다운로드 도구").strong());
            let ytdlp = match &self.tool_status.ytdlp_version {
                Some(version) if self.tool_status.ytdlp_outdated => {
                    RichText::new(format!("yt-dlp {version} (오래됨)")).color(crate::ui::common::warn_color())
                }
                Some(version) => RichText::new(format!("yt-dlp {version}")),
                None => RichText::new("yt-dlp 없음").color(crate::ui::common::err_color()),
            };
            ui.label(ytdlp);

            let ffmpeg = match &self.tool_status.ffmpeg_version {
                Some(version) => RichText::new(format!("ffmpeg {version}")),
                None => RichText::new("ffmpeg 없음").color(crate::ui::common::warn_color()),
            };
            ui.label(ffmpeg);

            let busy = self.installing.is_some();
            let ytdlp_label = match (&self.tool_status.ytdlp_version, self.tool_status.ytdlp_outdated) {
                (Some(_), true) => "yt-dlp 업데이트",
                (Some(_), false) => "yt-dlp 업데이트",
                (None, _) => "yt-dlp 설치",
            };
            if ui
                .add_enabled(!busy, egui::Button::new(ytdlp_label))
                .clicked()
            {
                actions.push(ConvertAction::InstallTool("yt-dlp"));
            }
            if ui
                .add_enabled(!busy, egui::Button::new("ffmpeg 설치"))
                .clicked()
            {
                actions.push(ConvertAction::InstallTool("ffmpeg"));
            }
            if let Some(what) = self.installing {
                ui.label(RichText::new(format!("{what} 설치 중...")).small());
            }
        });

        if self.tool_status.ytdlp_version.is_none() {
            ui.add(
                egui::Label::new(
                    RichText::new("yt-dlp 가 없으면 다운로드를 할 수 없습니다. 위의 버튼으로 설치해주세요.")
                        .small()
                        .color(crate::ui::common::warn_color()),
                )
                .wrap(),
            );
        } else if self.tool_status.ytdlp_outdated {
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "yt-dlp 버전이 오래되어 다운로드가 실패할 수 있습니다. 업데이트를 권장합니다.",
                    )
                    .small()
                    .color(crate::ui::common::warn_color()),
                )
                .wrap(),
            );
        } else if self.tool_status.ffmpeg_version.is_none() {
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "ffmpeg 이 없어 MP3 변환·영상 합치기를 건너뛰고 원본으로 저장합니다.",
                    )
                    .small()
                    .color(egui::Color32::GRAY),
                )
                .wrap(),
            );
        }

        ui.separator();
        ui.horizontal(|ui| {
            ui.heading("작업 큐");
            ui.add(egui::Label::new(
                RichText::new(self.summary()).color(egui::Color32::GRAY),
            ));
            if ui.button("전체 지우기").clicked() {
                actions.push(ConvertAction::Clear);
            }
        });

        if self.jobs.is_empty() {
            ui.label(
                RichText::new("URL을 입력하면 이곳에 진행 상황이 표시됩니다.")
                    .color(egui::Color32::GRAY),
            );
            return actions;
        }

        egui::ScrollArea::vertical()
            .id_salt("job-list")
            .max_height(320.0)
            .show(ui, |ui| {
                for job in self.jobs {
                    ui.horizontal(|ui| {
                        let status_color = match job.status {
                            JobStatus::Done => crate::ui::common::ok_color(),
                            JobStatus::Error(_) => crate::ui::common::err_color(),
                            JobStatus::Running => crate::ui::common::accent(),
                            JobStatus::Cancelled => crate::ui::common::warn_color(),
                            JobStatus::Waiting => egui::Color32::GRAY,
                        };
                        ui.label(RichText::new("●").color(status_color));
                        let display_title = if job.title.is_empty() {
                            job.url.clone()
                        } else {
                            job.title.clone()
                        };
                        let title_w = (ui.available_width() - 270.0).max(100.0);
                        crate::ui::common::fixed_label(ui, title_w, 18.0, display_title);
                        ui.label(job.status.label());
                        if job.status == JobStatus::Running {
                            ui.add(
                                egui::ProgressBar::new(job.percent / 100.0)
                                    .desired_width(110.0)
                                    .show_percentage(),
                            );
                            if !job.eta.is_empty() {
                                let eta = job.eta.clone();
                                ui.label(RichText::new(eta).small());
                            }
                        }
                        if ui.button("취소").clicked() {
                            actions.push(ConvertAction::Cancel(job.id));
                        }                    });
                    ui.separator();
                }
            });

        actions
    }

    pub fn options(&self, save_path: &str) -> JobOptions {
        JobOptions {
            mode: self.state.mode,
            quality: self.state.quality.clone(),
            format: self.state.format.clone(),
            video_quality: self.state.video_quality.clone(),
            video_format: self.state.video_format.clone(),
            save_path: save_path.to_string(),
        }
    }

    /// Human readable summary of the currently selected output settings.
    pub fn summary(&self) -> String {
        match self.state.mode {
            JobMode::Audio => {
                format!("{} · {} kbps", self.state.format.to_uppercase(), self.state.quality)
            }
            JobMode::Video => format!(
                "{} · {}",
                self.state.video_format.to_uppercase(),
                self.state.video_quality
            ),
        }
    }
}
