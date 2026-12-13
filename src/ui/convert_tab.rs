//! Convert/download part of the download tab: URL input, tools and queue.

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
    /// Folder (below the music folder) new MP3s are saved in. "" = the music folder.
    pub target_folder: String,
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
            target_folder: String::new(),
        }
    }
}

/// Actions the tab wants the app to perform.
pub enum ConvertAction {
    Convert(Vec<String>, JobMode),
    Cancel(usize),
    /// Remove finished jobs (done, failed, cancelled). Running ones stay.
    Clear,
    /// Run a failed or cancelled job again with the same options.
    Retry(usize),
    /// Play a finished download.
    Play(String),
    /// Open the folder that holds a finished download.
    Reveal(String),
    /// Run every failed job again.
    RetryFailed,
    /// Install / update `yt-dlp` or `ffmpeg`.
    InstallTool(&'static str),
}

pub struct ConvertTabView<'a> {
    pub state: &'a mut ConvertTabState,
    pub jobs: &'a [Job],
    pub deps_ready: bool,
    pub tool_status: &'a crate::deps::ToolStatus,
    pub installing: Option<&'a str>,
    /// Folders below the music folder, relative ("A\\B").
    pub folders: Vec<String>,
}

impl ConvertTabView<'_> {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Vec<ConvertAction> {
        use crate::ui::common;
        let mut actions = Vec::new();

        // Missing tools are the first thing to fix.
        if !self.deps_ready {
            self.missing_tools_banner(ui, &mut actions);
            ui.add_space(10.0);
        }

        common::full_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("새로 받기").size(15.0).strong().color(common::text_strong()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let selected = if self.state.mode == JobMode::Audio { 0 } else { 1 };
                    if let Some(i) = common::segmented(ui, &["음악 (MP3)", "동영상"], selected) {
                        self.state.mode = if i == 0 { JobMode::Audio } else { JobMode::Video };
                    }
                });
            });
            ui.add_space(8.0);

            egui::TextEdit::multiline(&mut self.state.input)
                .hint_text("YouTube 주소를 붙여넣으세요. 여러 개는 줄바꿈으로 구분해요.")
                .desired_rows(3)
                .margin(egui::Margin::symmetric(10.0, 8.0))
                .desired_width(ui.available_width())
                .show(ui);
            ui.add_space(10.0);

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                if self.state.mode == JobMode::Audio {
                    option(ui, "음질", |ui| {
                        egui::ComboBox::from_id_salt("convert-quality")
                            .width(120.0)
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
                    });
                    option(ui, "형식", |ui| {
                        egui::ComboBox::from_id_salt("convert-format")
                            .width(90.0)
                            .selected_text(self.state.format.to_uppercase())
                            .show_ui(ui, |ui| {
                                for f in ["mp3", "m4a", "wav", "flac"] {
                                    ui.selectable_value(
                                        &mut self.state.format,
                                        f.to_string(),
                                        f.to_uppercase(),
                                    );
                                }
                            });
                    });
                    if !self.folders.is_empty() || !self.state.target_folder.is_empty() {
                        if !self.state.target_folder.is_empty()
                            && !self.folders.contains(&self.state.target_folder)
                        {
                            self.state.target_folder.clear();
                        }
                        let shown = if self.state.target_folder.is_empty() {
                            "음악 폴더 (맨 위)".to_string()
                        } else {
                            format!("📁 {}", self.state.target_folder.replace('\\', " › "))
                        };
                        option(ui, "저장할 폴더", |ui| {
                            egui::ComboBox::from_id_salt("convert-folder")
                                .width(220.0)
                                .selected_text(shown)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.state.target_folder,
                                        String::new(),
                                        "음악 폴더 (맨 위)",
                                    );
                                    for folder in &self.folders {
                                        ui.selectable_value(
                                            &mut self.state.target_folder,
                                            folder.clone(),
                                            format!("📁 {}", folder.replace('\\', " › ")),
                                        );
                                    }
                                });
                        });
                    }
                } else {
                    option(ui, "화질", |ui| {
                        egui::ComboBox::from_id_salt("convert-video-quality")
                            .width(140.0)
                            .selected_text(video_quality_label(&self.state.video_quality))
                            .show_ui(ui, |ui| {
                                for q in ["best", "1080", "720", "480"] {
                                    ui.selectable_value(
                                        &mut self.state.video_quality,
                                        q.to_string(),
                                        video_quality_label(q),
                                    );
                                }
                            });
                    });
                    option(ui, "형식", |ui| {
                        egui::ComboBox::from_id_salt("convert-video-format")
                            .width(90.0)
                            .selected_text(self.state.video_format.to_uppercase())
                            .show_ui(ui, |ui| {
                                for f in ["mp4", "mkv", "webm"] {
                                    ui.selectable_value(
                                        &mut self.state.video_format,
                                        f.to_string(),
                                        f.to_uppercase(),
                                    );
                                }
                            });
                    });
                }
            });
            ui.add_space(12.0);

            let (valid, invalid, duplicates) = converter::analyze_input(&self.state.input);
            let mut summary = if valid.is_empty() {
                "주소를 넣으면 바로 받을 수 있어요".to_string()
            } else {
                format!("받을 주소 {}개", valid.len())
            };
            if duplicates > 0 {
                summary.push_str(&format!(" · 중복 {}개 뺌", duplicates));
            }
            if !invalid.is_empty() {
                summary.push_str(&format!(" · 잘못된 주소 {}개", invalid.len()));
            }
            ui.horizontal(|ui| {
                // Button first so it can never be pushed out of the window.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let enabled = !valid.is_empty() && self.deps_ready;
                    let label = if self.state.mode == JobMode::Audio {
                        "⬇  음악 받기"
                    } else {
                        "⬇  동영상 받기"
                    };
                    if ui.add_enabled(enabled, common::primary_button(label)).clicked() {
                        actions.push(ConvertAction::Convert(valid.clone(), self.state.mode));
                    }
                    let color = if invalid.is_empty() {
                        common::muted()
                    } else {
                        common::warn_color()
                    };
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(summary.clone()).size(12.5).color(color))
                                .truncate(),
                        );
                    });
                });
            });
            self.state.last_analysis = summary;
        });

        ui.add_space(10.0);
        self.queue_card(ui, &mut actions);
        actions
    }

    /// Warning card with install buttons when yt-dlp or ffmpeg is missing.
    fn missing_tools_banner(&self, ui: &mut egui::Ui, actions: &mut Vec<ConvertAction>) {
        use crate::ui::common;
        common::card()
            .fill(common::warn_color().gamma_multiply(0.10))
            .stroke(egui::Stroke::new(1.0_f32, common::warn_color().gamma_multiply(0.5)))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("⚠").size(18.0).color(common::warn_color()));
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("받기 전에 도구 설치가 필요해요")
                                .strong()
                                .color(common::text_strong()),
                        );
                        ui.label(
                            RichText::new("yt-dlp는 YouTube에서 받고, ffmpeg는 MP3로 바꿔줘요.")
                                .size(12.0)
                                .color(common::muted()),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let busy = self.installing.is_some();
                        if let Some(what) = self.installing {
                            ui.label(RichText::new(format!("{what} 설치 중…")).small());
                        }
                        if self.tool_status.ffmpeg_version.is_none()
                            && ui.add_enabled(!busy, egui::Button::new("ffmpeg 설치")).clicked()
                        {
                            actions.push(ConvertAction::InstallTool("ffmpeg"));
                        }
                        if self.tool_status.ytdlp_version.is_none()
                            && ui
                                .add_enabled(!busy, common::primary_button("yt-dlp 설치"))
                                .clicked()
                        {
                            actions.push(ConvertAction::InstallTool("yt-dlp"));
                        }
                    });
                });
            });
    }

    /// The job list, always visible, with an empty state.
    fn queue_card(&mut self, ui: &mut egui::Ui, actions: &mut Vec<ConvertAction>) {
        use crate::ui::common;
        common::full_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("작업 목록").size(15.0).strong().color(common::text_strong()),
                );
                let running = self
                    .jobs
                    .iter()
                    .filter(|j| matches!(j.status, JobStatus::Running | JobStatus::Waiting))
                    .count();
                let done = self.jobs.iter().filter(|j| j.status == JobStatus::Done).count();
                if running > 0 {
                    common::badge(ui, format!("진행 {running}"), common::accent());
                }
                if done > 0 {
                    common::badge(ui, format!("완료 {done}"), common::ok_color());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let finished = self
                        .jobs
                        .iter()
                        .filter(|j| {
                            matches!(
                                j.status,
                                JobStatus::Done | JobStatus::Error(_) | JobStatus::Cancelled
                            )
                        })
                        .count();
                    let failed = self
                        .jobs
                        .iter()
                        .filter(|j| matches!(j.status, JobStatus::Error(_)))
                        .count();
                    if finished > 0
                        && ui
                            .button("끝난 작업 지우기")
                            .on_hover_text("진행 중인 작업은 그대로 둡니다")
                            .clicked()
                    {
                        actions.push(ConvertAction::Clear);
                    }
                    if failed > 0 && ui.button(format!("실패 {failed}개 다시")).clicked() {
                        actions.push(ConvertAction::RetryFailed);
                    }
                    ui.label(RichText::new(self.summary()).size(12.0).color(common::muted()));
                });
            });
            ui.add_space(6.0);

            if self.jobs.is_empty() {
                ui.add_space(18.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("⬇").size(26.0).color(common::muted()));
                    ui.label(
                        RichText::new("아직 받은 게 없어요").strong().color(common::subtle()),
                    );
                    ui.label(
                        RichText::new("주소를 넣거나 AI 대화에서 부탁하면 여기에 진행 상황이 보여요.")
                            .size(12.0)
                            .color(common::muted()),
                    );
                });
                ui.add_space(18.0);
                return;
            }

            egui::ScrollArea::vertical()
                .id_salt("job-list")
                .auto_shrink([false, true])
                .max_height((ui.available_height() - 8.0).max(120.0))
                .show(ui, |ui| {
                    for job in self.jobs {
                        job_row(ui, job, actions);
                    }
                });
        });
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

/// A small caption above a control.
fn option(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(RichText::new(label).size(12.0).color(crate::ui::common::muted()));
        add(ui);
    });
}

fn video_quality_label(quality: &str) -> String {
    match quality {
        "best" => "가장 높은 화질".to_string(),
        other => format!("{other}p 이하"),
    }
}

/// One job: status dot, title, state, progress and a cancel button.
fn job_row(ui: &mut egui::Ui, job: &Job, actions: &mut Vec<ConvertAction>) {
    use crate::ui::common;
    let status_color = match job.status {
        JobStatus::Done => common::ok_color(),
        JobStatus::Error(_) => common::err_color(),
        JobStatus::Running => common::accent(),
        JobStatus::Cancelled => common::warn_color(),
        JobStatus::Waiting => common::muted(),
    };
    egui::Frame::none()
        .fill(ui.visuals().faint_bg_color)
        .rounding(10.0)
        .inner_margin(egui::Margin::symmetric(10.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(10.0, 18.0), egui::Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, status_color);
                let display_title = if job.title.is_empty() {
                    job.url.clone()
                } else {
                    job.title.clone()
                };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let finished = matches!(
                        job.status,
                        JobStatus::Done | JobStatus::Error(_) | JobStatus::Cancelled
                    );
                    let icon = |ui: &mut egui::Ui, text: &str, hover: &str| {
                        ui.add(egui::Button::new(RichText::new(text).color(common::subtle())).frame(false))
                            .on_hover_text(hover)
                            .clicked()
                    };
                    if !finished && icon(ui, "✕", "취소") {
                        actions.push(ConvertAction::Cancel(job.id));
                    }
                    if matches!(job.status, JobStatus::Error(_) | JobStatus::Cancelled)
                        && icon(ui, "↻", "다시 받기")
                    {
                        actions.push(ConvertAction::Retry(job.id));
                    }
                    if job.status == JobStatus::Done && !job.file_path.is_empty() {
                        if icon(ui, "📂", "폴더 열기") {
                            actions.push(ConvertAction::Reveal(job.file_path.clone()));
                        }
                        if job.options.mode == crate::converter::JobMode::Audio
                            && icon(ui, "▶", "재생")
                        {
                            actions.push(ConvertAction::Play(job.file_path.clone()));
                        }
                    }
                    if job.status == JobStatus::Running {
                        if !job.eta.is_empty() {
                            ui.label(RichText::new(job.eta.clone()).size(11.5).color(common::muted()));
                        }
                        ui.add(
                            egui::ProgressBar::new(job.percent / 100.0)
                                .desired_width(120.0)
                                .desired_height(8.0)
                                .fill(common::accent())
                                .rounding(4.0),
                        );
                        ui.label(
                            RichText::new(format!("{:.0}%", job.percent))
                                .size(12.0)
                                .color(common::subtle()),
                        );
                    } else if let JobStatus::Error(reason) = &job.status {
                        common::badge(ui, "실패", status_color).on_hover_text(reason.clone());
                    } else {
                        common::badge(ui, job.status.label(), status_color);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(display_title).color(common::text_strong()))
                                .truncate(),
                        );
                    });
                });
            });
            if let JobStatus::Error(reason) = &job.status {
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(friendly_error(reason)).size(11.5).color(common::err_color()),
                        )
                        .truncate(),
                    )
                    .on_hover_text(reason.clone());
                });
            }
        });
    ui.add_space(4.0);
}

/// A short, plain reason for a failed download. The raw yt-dlp message
/// stays in the tooltip.
pub fn friendly_error(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let reason = if lower.contains("403") || lower.contains("forbidden") {
        "YouTube가 잠시 막았어요. 조금 뒤 다시 받아보세요."
    } else if lower.contains("private video") || lower.contains("비공개") {
        "비공개 영상이에요."
    } else if lower.contains("sign in to confirm your age")
        || (lower.contains("age") && lower.contains("restrict")) {
        "나이 제한 영상이라 받을 수 없어요."
    } else if lower.contains("video unavailable") || lower.contains("not available") {
        "볼 수 없는 영상이에요. 삭제됐거나 지역 제한이 있어요."
    } else if lower.contains("unsupported url") || lower.contains("is not a valid url") {
        "지원하지 않는 주소예요."
    } else if lower.contains("ffmpeg") {
        "ffmpeg가 없어서 변환하지 못했어요. 설정에서 설치해 주세요."
    } else if lower.contains("timed out") || lower.contains("connection") || lower.contains("network") {
        "인터넷 연결이 불안정해요. 다시 받아보세요."
    } else if lower.contains("no space") || lower.contains("디스크") {
        "저장 공간이 부족해요."
    } else {
        return raw.lines().next().unwrap_or(raw).trim().to_string();
    };
    reason.to_string()
}

#[cfg(test)]
mod friendly_error_tests {
    use super::friendly_error;

    #[test]
    fn common_failures_get_plain_reasons() {
        assert!(friendly_error("ERROR: HTTP Error 403: Forbidden").contains("막았어요"));
        assert!(friendly_error("ERROR: [youtube] abc: Private video").contains("비공개"));
        assert!(friendly_error("ERROR: [youtube] x: Video unavailable").contains("볼 수 없는"));
        assert_eq!(friendly_error("첫 줄\n둘째 줄"), "첫 줄");
    }
}
