//! Convert tab: URL input, download queue and progress.

use egui::{Align, Layout, RichText};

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
}

pub struct ConvertTabView<'a> {
    pub state: &'a mut ConvertTabState,
    pub jobs: &'a [Job],
    pub deps_ready: bool,
}

impl ConvertTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<ConvertAction> {
        let mut actions = Vec::new();

        ui.heading("변환");
        ui.label(
            RichText::new(
                "YouTube, Instagram, TikTok, Douyin, Xiaohongshu 주소를 넣으면 자동으로 다운로드·변환합니다.",
            )
            .color(egui::Color32::GRAY),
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
            .show(ui);

        ui.horizontal(|ui| {
            let (valid, invalid, duplicates) = converter::analyze_input(&self.state.input);
            let mut summary = format!("유효 URL {}개", valid.len());
            if duplicates > 0 {
                summary.push_str(&format!(" · 중복 {}개 제외", duplicates));
            }
            if !invalid.is_empty() {
                summary.push_str(&format!(" · 잘못된 URL {}개", invalid.len()));
            }
            ui.label(summary.clone());
            self.state.last_analysis = summary;

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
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
            });
        });

        ui.separator();
        ui.horizontal(|ui| {
            ui.heading("작업 큐");
            ui.label(RichText::new(self.summary()).color(egui::Color32::GRAY));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("전체 지우기").clicked() {
                    actions.push(ConvertAction::Clear);
                }
            });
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
            .max_height(360.0)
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
                        ui.add_sized([320.0, 18.0], egui::Label::new(display_title).truncate());
                        ui.label(job.status.label());
                        if job.status == JobStatus::Running {
                            ui.add(
                                egui::ProgressBar::new(job.percent / 100.0)
                                    .desired_width(120.0)
                                    .show_percentage(),
                            );
                            if !job.eta.is_empty() {
                                let eta = job.eta.clone();
                                ui.label(RichText::new(eta).small());
                            }
                        }
                        if ui.button("취소").clicked() {
                            actions.push(ConvertAction::Cancel(job.id));
                        }
                    });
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
            JobMode::Audio => format!("{} · {} kbps", self.state.format.to_uppercase(), self.state.quality),
            JobMode::Video => {
                format!("{} · {}", self.state.video_format.to_uppercase(), self.state.video_quality)
            }
        }
    }
}
