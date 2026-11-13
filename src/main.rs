//! YT MP3 (Rust) - light and fast desktop player / downloader.

// Hide the console window on Windows release builds (no CMD popping up).
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

// Some helper APIs are kept for upcoming features (metadata parsing, extra
// provider endpoints, ...).
#![allow(dead_code)]

mod converter;
mod deps;
mod fonts;
mod library_ops;
mod library;
mod player;
mod providers;
mod settings;
mod ui;
mod updater;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;

use converter::{Job, JobMode, JobOptions, JobStatus, QueueEvent};
use player::Player;
use providers::{LoginEvent, ProviderKind};
use settings::Settings;
use updater::UpdateState;

use ui::ai_tab::{AiAction, AiTabState, AiTabView, ChatMessage, DownloadActivity};
use ui::common;
use ui::convert_tab::{ConvertAction, ConvertTabState, ConvertTabView};
use ui::player_tab::{PlayerTabState, PlayerTabView};
use ui::settings_tab::{SettingsAction, SettingsTabState, SettingsTabView};

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    /// Chat with the AI DJ. This is the main screen.
    Home,
    Player,
    /// URL / MP3 / video conversion and the job queue.
    Downloader,
    Settings,
}

/// How many recently played tracks auto DJ must not repeat.
const AUTO_DJ_NO_REPEAT: usize = 5;

/// Messages produced by background workers.
enum WorkerMessage {
    Queue(QueueEvent),
    Usage(String, String),
    ProbedModels(String, Vec<providers::ModelInfo>),
    GeminiKey(Result<crate::settings::ProviderAccount, String>),
    /// Progress note of the AI chat.
    AiChatNote(String),
    /// The chat finished: the songs to download (or an error).
    AiChatDone(u64, Result<(Vec<PlannedItem>, providers::UsageInfo, String), String>),
    /// The library clean-up plan is ready.
    LibraryPlan(u64, Result<(Vec<providers::FilePlan>, providers::UsageInfo, String), String>),
    /// The queue plan is ready.
    QueuePlan(u64, Result<(Vec<(String, String)>, providers::UsageInfo, String), String>),
    /// The assistant picked the next song (auto DJ).
    NextTrack(Option<String>),
    /// The assistant decided what has to be done with the request.
    AgentPlan(u64, Result<(Vec<providers::AgentStep>, String, providers::UsageInfo, String), String>),
    /// Installing `yt-dlp` / `ffmpeg` finished.
    ToolInstalled(String, Result<String, String>),
}

/// A song the assistant found on YouTube.
#[derive(Debug, Clone)]
struct PlannedItem {
    label: String,
    url: String,
    kind: providers::PlanKind,
    /// `Some(reason)` when the song was skipped (duplicate, not found, ...).
    skipped: Option<String>,
}

/// Does the error message mean that the OAuth token is not valid any more?
fn is_auth_error(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("401")
        || error.contains("unauthenticated")
        || error.contains("invalid authentication")
        || error.contains("unauthorized")
        || error.contains("invalid_grant")
}

/// Normalize a title so "IU - 밤편지" and "iu 밤편지" compare equal.
fn normalize_title(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Add a played track to the history (newest last, no duplicates, capped).
fn remember_recent_play(recent: &mut Vec<String>, path: &str, max: usize) {
    if path.is_empty() {
        return;
    }
    recent.retain(|recent| recent != path);
    recent.push(path.to_string());
    if recent.len() > max {
        let drop = recent.len() - max;
        recent.drain(0..drop);
    }
}

/// Paths auto DJ must avoid: the current track plus the last `window` plays.
fn blocked_recent_paths(recent: &[String], current: &str, window: usize) -> Vec<String> {
    let mut blocked: Vec<String> = recent.iter().rev().take(window).cloned().collect();
    if !current.is_empty() {
        blocked.push(current.to_string());
    }
    blocked
}

/// The YouTube video id of a watch URL.
fn video_id(url: &str) -> String {    if let Some((_, query)) = url.split_once('?') {
        for pair in query.split('&') {
            if let Some(value) = pair.strip_prefix("v=") {
                return value.to_string();
            }
        }
    }
    String::new()
}

/// Pick the search result that matches the wanted item best.
fn pick_best_match(
    candidates: &[(String, String)],
    wanted: &str,
    kind: providers::PlanKind,
) -> Option<(String, String)> {
    let wanted = normalize_title(wanted);
    let mut fallback = None;
    for (title, url) in candidates {
        if fallback.is_none() {
            fallback = Some((title.clone(), url.clone()));
        }
        if wanted.is_empty() || kind == providers::PlanKind::Video {
            // For videos the first result of the query is the best guess.
            if kind == providers::PlanKind::Video {
                break;
            }
            continue;
        }
        let normalized = normalize_title(title);
        if normalized.contains(&wanted) || wanted.contains(&normalized) {
            return Some((title.clone(), url.clone()));
        }
    }
    fallback
}

struct YtMp3App {
    tab: Tab,
    settings: Settings,
    player: Player,
    tracks: Vec<library::Track>,
    tree: library::FolderNode,
    jobs: Vec<Job>,
    next_job_id: usize,
    worker_tx: std::sync::mpsc::Sender<WorkerMessage>,
    worker_rx: std::sync::mpsc::Receiver<WorkerMessage>,
    cancel_flags: HashMap<usize, Arc<Mutex<bool>>>,
    player_tab: PlayerTabState,
    convert_tab: ConvertTabState,
    ai_tab: AiTabState,
    settings_tab: SettingsTabState,
    update_state: UpdateState,
    login_handle: Option<providers::LoginHandle>,
    models_by_account: Vec<(String, Vec<providers::ModelInfo>)>,
    usage_by_account: Vec<(String, String)>,
    tool_status: deps::ToolStatus,
    installing_tool: Option<String>,
    /// Id of the running AI request (older results are ignored).
    ai_request_id: u64,
    /// When the running request started (watchdog).
    ai_busy_since: Option<Instant>,
    /// Download job that should start playing as soon as it finishes.
    agent_autoplay_job: Option<usize>,
    /// Download jobs that should be added to the queue when they finish.
    agent_queue_jobs: HashMap<usize, String>,
    /// Jobs started from the chat, with their display title. Used for the
    /// download indicator at the top right of the chat.
    chat_jobs: HashMap<usize, String>,
    /// Tracks that actually played recently (oldest first).
    recent_plays: Vec<String>,
    /// The track seen on the previous frame, used to detect track changes.
    last_seen_path: String,
    /// Whether the sidebar menu is expanded.
    sidebar_open: bool,
    toast: Option<(String, bool, Instant)>,
}

impl YtMp3App {
    fn new(settings: Settings) -> Result<Self, String> {
        let player = Player::new()?;
        let (worker_tx, worker_rx) = std::sync::mpsc::channel();
        let tracks = library::scan(&settings.audio_root());
        let tree = library::build_tree(&settings.audio_root(), &tracks);

        // Allows starting on a specific tab (useful for testing / shortcuts).
        let tab = match std::env::var("Y2MP3_TAB").as_deref() {
            Ok("player") => Tab::Player,
            Ok("convert") | Ok("downloader") | Ok("downloads") => Tab::Downloader,
            Ok("settings") => Tab::Settings,
            // "ai", "home", "chat", "download" and anything else start on Home.
            _ => Tab::Home,
        };
        let recent_plays = settings.recent_plays.clone();

        // Check the download tools before the settings are moved into the app.
        let tool_status = deps::status(&settings.ytdlp_path, &settings.ffmpeg_path);

        let mut app = Self {
            tab,
            settings,
            player,
            tracks,
            tree,
            jobs: Vec::new(),
            next_job_id: 1,
            worker_tx,
            worker_rx,
            cancel_flags: HashMap::new(),
            player_tab: PlayerTabState::default(),
            convert_tab: ConvertTabState::default(),
            ai_tab: AiTabState::default(),
            settings_tab: SettingsTabState::default(),
            update_state: UpdateState {
                current_version: updater::current_version(),
                ..Default::default()
            },
            login_handle: None,
            models_by_account: Vec::new(),
            usage_by_account: Vec::new(),
            tool_status,
            installing_tool: None,
            ai_request_id: 0,
            ai_busy_since: None,
            agent_autoplay_job: None,
            agent_queue_jobs: HashMap::new(),
            chat_jobs: HashMap::new(),
            recent_plays,
            last_seen_path: String::new(),
            sidebar_open: true,
            toast: None,
        };

        // Restore the model list for already signed-in accounts.
        app.refresh_models();
        // The library root starts expanded.
        app.expand_root();
        // Fetch the quota of the default account in the background so the
        // settings tab shows it right away.
        if let Some(account) = app.settings.default_account().cloned() {
            app.refresh_usage(&account.id);
        }
        Ok(app)
    }

    fn show_toast(&mut self, message: &str, error: bool) {
        self.toast = Some((message.to_string(), error, Instant::now()));
    }

    fn reload_library(&mut self) {
        self.tracks = library::scan(&self.settings.audio_root());
        self.tree = library::build_tree(&self.settings.audio_root(), &self.tracks);
        self.expand_root();
    }

    /// Make sure the library root is expanded (the user can still collapse it).
    fn expand_root(&mut self) {
        let root = self.tree.path.clone();
        if root.is_empty() {
            return;
        }
        let expanded = &mut self.player_tab.expanded;
        expanded.retain(|path| path != &root);
        expanded.insert(0, root);
    }

    fn deps_ready(&self) -> bool {
        // yt-dlp is mandatory; an outdated one fails with HTTP 403.
        self.tool_status.ytdlp_version.is_some() && !self.tool_status.ytdlp_outdated
    }

    /// Download `yt-dlp` / `ffmpeg` in the background.
    fn install_tool(&mut self, what: &'static str) {
        if self.installing_tool.is_some() {
            return;
        }
        self.installing_tool = Some(what.to_string());
        self.show_toast(&format!("{what} 을(를) 설치합니다..."), false);
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let result = match what {
                "ffmpeg" => deps::install_ffmpeg(),
                _ => deps::install_ytdlp(),
            };
            let _ = tx.send(WorkerMessage::ToolInstalled(what.to_string(), result));
        });
    }

    /// The provider the AI downloader uses automatically.
    ///
    /// Whichever account is signed in (default account first) is used, so a
    /// Codex login talks to Codex and a Gemini login talks to Gemini.
    fn active_ai_account(&self) -> Option<crate::settings::ProviderAccount> {
        self.settings
            .default_account()
            .filter(|account| account.is_logged_in())
            .cloned()
            .or_else(|| {
                self.settings
                    .accounts
                    .iter()
                    .find(|a| a.is_logged_in())
                    .cloned()
            })
    }

    fn start_jobs(&mut self, urls: &[String], mode: JobMode) {
        let items: Vec<(String, JobMode)> = urls.iter().map(|url| (url.clone(), mode)).collect();
        self.start_job_list(&items);
    }

    /// Queue downloads where every item decides on its own (audio / video).
    fn start_job_list(&mut self, items: &[(String, JobMode)]) {
        let Some(ytdlp) = converter::ytdlp_path(&self.settings.ytdlp_path) else {
            self.show_toast("yt-dlp 를 찾을 수 없습니다.", true);
            return;
        };
        let ffmpeg = converter::ffmpeg_path(&self.settings.ffmpeg_path);

        for (url, mode) in items {
            let save_path = match mode {
                JobMode::Audio => self.settings.audio_root(),
                JobMode::Video => self.settings.video_root(),
            };
            let options = JobOptions {
                mode: *mode,
                quality: self.convert_tab.quality.clone(),
                format: self.convert_tab.format.clone(),
                video_quality: self.convert_tab.video_quality.clone(),
                video_format: self.convert_tab.video_format.clone(),
                save_path,
            };

            let id = self.next_job_id;
            self.next_job_id += 1;
            self.jobs.push(Job {
                id,
                url: url.clone(),
                title: url.clone(),
                status: JobStatus::Waiting,
                percent: 0.0,
                eta: String::new(),
                file_path: String::new(),
                options: options.clone(),
            });

            let cancel = Arc::new(Mutex::new(false));
            self.cancel_flags.insert(id, cancel.clone());
            let tx = self.worker_tx.clone();
            let url = url.clone();
            let ytdlp = ytdlp.clone();
            let ffmpeg = ffmpeg.clone();
            std::thread::spawn(move || {
                let (job_tx, job_rx) = std::sync::mpsc::channel::<QueueEvent>();
                let worker = tx.clone();
                let forwarder = std::thread::spawn(move || {
                    while let Ok(event) = job_rx.recv() {
                        if worker.send(WorkerMessage::Queue(event)).is_err() {
                            break;
                        }
                    }
                });
                converter::run_job(
                    id,
                    &url,
                    &options,
                    &ytdlp,
                    ffmpeg.as_deref(),
                    job_tx.clone(),
                    cancel,
                );
                drop(job_tx);
                let _ = forwarder.join();
            });
        }
    }

    fn poll_workers(&mut self) {
        while let Ok(message) = self.worker_rx.try_recv() {
            match message {
                WorkerMessage::Queue(event) => {
                    if event.id == usize::MAX {
                        continue;
                    }
                    let status = event.status.clone();
                    if let Some(job) = self.jobs.iter_mut().find(|j| j.id == event.id) {
                        job.status = status.clone();
                        job.percent = event.percent;
                        job.eta = event.eta.clone();
                        if !event.title.is_empty() {
                            job.title = event.title.clone();
                        }
                        if !event.file_path.is_empty() {
                            job.file_path = event.file_path.clone();
                        }
                    }
                    if matches!(
                        &status,
                        JobStatus::Done | JobStatus::Error(_) | JobStatus::Cancelled
                    ) {
                        self.chat_jobs.remove(&event.id);
                    }
                    if status == JobStatus::Done {
                        self.reload_library();
                        let file_path = if event.file_path.is_empty() {
                            self.jobs
                                .iter()
                                .find(|job| job.id == event.id)
                                .map(|job| job.file_path.clone())
                                .unwrap_or_default()
                        } else {
                            event.file_path.clone()
                        };
                        let title = if event.title.is_empty() {
                            self.jobs
                                .iter()
                                .find(|job| job.id == event.id)
                                .map(|job| job.title.clone())
                                .unwrap_or_default()
                        } else {
                            event.title.clone()
                        };

                        // "받고 틀어줘": play the file as soon as it is ready.
                        if self.agent_autoplay_job == Some(event.id) {
                            self.agent_autoplay_job = None;
                            if !file_path.is_empty() {
                                match self.player.play_file(&file_path) {
                                    Ok(()) => {
                                        let note = format!("▶ 자동 재생: {title}");
                                        self.player_tab.status = note.clone();
                                        self.ai_tab.status = note.clone();
                                        self.ai_tab.messages.push(ChatMessage::assistant(note));
                                    }
                                    Err(e) => {
                                        let note = format!("재생할 수 없습니다: {e}");
                                        self.player_tab.status = note.clone();
                                        self.ai_tab.messages.push(ChatMessage::assistant(note));
                                    }
                                }
                            }
                        }

                        // "큐에 추가": the download finished, add it now.
                        if let Some(queue_title) = self.agent_queue_jobs.remove(&event.id) {
                            let track = self
                                .tracks
                                .iter()
                                .find(|track| track.path == file_path)
                                .cloned()
                                .or_else(|| {
                                    if file_path.is_empty() {
                                        None
                                    } else {
                                        Some(crate::library::Track {
                                            id: file_path.clone(),
                                            path: file_path.clone(),
                                            file_name: queue_title.clone(),
                                            title: queue_title.clone(),
                                            artist: String::new(),
                                            album: String::new(),
                                            ext: "mp3".into(),
                                            size: 0,
                                            modified_at: 0,
                                        })
                                    }
                                });
                            if let Some(track) = track {
                                if !self.player_tab.queue.iter().any(|t| t.path == track.path) {
                                    self.player_tab.queue.push(track);
                                    self.ai_tab.messages.push(ChatMessage::assistant(format!(
                                        "큐에 추가: {queue_title}"
                                    )));
                                }
                            }
                        }
                    } else if matches!(status, JobStatus::Error(_) | JobStatus::Cancelled) {
                        // A failed download must not leave a stale autoplay or
                        // queue promise behind.
                        if self.agent_autoplay_job == Some(event.id) {
                            self.agent_autoplay_job = None;
                        }
                        if self.agent_queue_jobs.remove(&event.id).is_some() {
                            self.ai_tab.messages.push(ChatMessage::assistant(
                                "다운로드가 끝나지 않아 큐에 추가하지 못했습니다.".to_string(),
                            ));
                        }
                    }
                }
                WorkerMessage::Usage(id, text) => {
                    self.usage_by_account.retain(|(uid, _)| uid != &id);
                    self.usage_by_account.push((id, text));
                }
                WorkerMessage::ProbedModels(id, models) => {
                    self.models_by_account.retain(|(uid, _)| uid != &id);
                    self.models_by_account.push((id.clone(), models));
                    let usable = self
                        .models_by_account
                        .iter()
                        .find(|(uid, _)| *uid == id)
                        .map(|(_, list)| {
                            list.iter()
                                .filter(|m| m.status == providers::ModelStatus::Works)
                                .count()
                        })
                        .unwrap_or(0);
                    self.show_toast(
                        &format!("사용 가능한 모델 {usable}개 / 전체 {}개", models_len(&self, &id)),
                        usable > 0,
                    );
                }
                WorkerMessage::GeminiKey(result) => match result {
                    Ok(account) => {
                        // Replace only a previous API-key Gemini account;
                        // OAuth accounts are kept alongside it.
                        let previous_was_default = self
                            .settings
                            .accounts
                            .iter()
                            .find(|a| a.id == self.settings.default_account_id)
                            .map(|a| a.kind == "gemini" && !a.api_key.is_empty())
                            .unwrap_or(true);
                        self.settings
                            .accounts
                            .retain(|a| !(a.kind == "gemini" && !a.api_key.is_empty()));
                        self.settings.accounts.push(account.clone());
                        if previous_was_default {
                            self.settings.default_account_id = account.id.clone();
                        }
                        self.models_by_account
                            .retain(|(id, _)| id != &account.id);
                        let _ = self.settings.save();
                        self.settings_tab.gemini_key_input.clear();
                        self.settings_tab.login_message =
                            "Gemini API 키 연결 완료".into();
                        self.refresh_models();
                        self.show_toast("Gemini API 키로 연결했습니다.", false);
                    }
                    Err(e) => {
                        self.settings_tab.login_message = e.clone();
                        self.show_toast(&e, true);
                    }
                },
                WorkerMessage::ToolInstalled(what, result) => {
                    self.installing_tool = None;
                    // Re-read the tool versions after the install.
                    self.tool_status =
                        deps::status(&self.settings.ytdlp_path, &self.settings.ffmpeg_path);
                    match result {
                        Ok(path) => {
                            self.show_toast(&format!("{what} 설치 완료: {path}"), false);
                        }
                        Err(e) => {
                            self.show_toast(&format!("{what} 설치 실패: {e}"), true);
                        }
                    }
                }
                WorkerMessage::AiChatNote(note) => {
                    self.ai_tab.status = note;
                }
                WorkerMessage::AgentPlan(id, result) => {
                    if id != self.ai_request_id {
                        return;
                    }
                    match result {
                        Ok((steps, reply, usage, _model)) => {
                            self.apply_usage_info(&usage);
                            self.run_agent_plan(steps, reply);
                        }
                        Err(e) => {
                            self.ai_tab.busy = false;
                            self.ai_tab.status = e.clone();
                            self.ai_tab.messages.push(ChatMessage::assistant(e.clone()));
                            self.show_toast(&e, true);
                        }
                    }
                }
                WorkerMessage::LibraryPlan(id, result) => {
                    if id != self.ai_request_id {
                        return;
                    }
                    self.ai_tab.busy = false;
                    match result {
                        Ok((plans, usage, _model)) => {
                            self.apply_usage_info(&usage);
                            let mut summary = Vec::new();
                            for plan in &plans {
                                let mut line = format!("· {}", plan.file_name());
                                if !plan.folder.trim().is_empty() {
                                    line.push_str(&format!("  [{}]", plan.folder.trim()));
                                }
                                if !plan.duplicate_of.trim().is_empty() {
                                    line.push_str(" (중복)");
                                }
                                summary.push(line);
                            }
                            self.ai_tab.pending_tidy = plans;
                            self.ai_tab
                                .messages
                                .push(ChatMessage::assistant(format!(
                                    "정리 계획을 만들었습니다. 확인 후 '정리 적용'을 누르세요.\n{}",
                                    summary.join("\n")
                                )));
                            self.ai_tab.status = "정리 계획이 준비되었습니다.".into();
                        }
                        Err(e) => {
                            let message = format!("정리 계획을 만들지 못했습니다: {e}");
                            self.ai_tab.status = message.clone();
                            self.ai_tab.messages.push(ChatMessage::assistant(message.clone()));
                            self.show_toast(&message, true);
                        }
                    }
                }
                WorkerMessage::QueuePlan(id, result) => {
                    if id != self.ai_request_id {
                        return;
                    }
                    self.ai_tab.busy = false;
                    match result {
                        Ok((tracks, usage, _model)) => {
                            self.apply_usage_info(&usage);
                            let mut queue: Vec<library::Track> = Vec::new();
                            let mut lines: Vec<String> = Vec::new();
                            for (path, reason) in &tracks {
                                if let Some(track) =
                                    self.tracks.iter().find(|t| t.path == *path)
                                {
                                    queue.push(track.clone());
                                    let mut line = format!("· {}", track.title);
                                    if !reason.is_empty() {
                                        line.push_str(&format!(" — {reason}"));
                                    }
                                    lines.push(line);
                                }
                            }
                            self.player_tab.queue = queue;
                            self.ai_tab.messages.push(ChatMessage::assistant(format!(
                                "재생 큐를 만들었습니다 ({}곡).\n{}",
                                lines.len(),
                                lines.join("\n")
                            )));
                            self.ai_tab.status = format!("{}곡 큐 완성", lines.len());
                        }
                        Err(e) => {
                            let message = format!("큐를 만들지 못했습니다: {e}");
                            self.ai_tab.status = message.clone();
                            self.ai_tab.messages.push(ChatMessage::assistant(message.clone()));
                            self.show_toast(&message, true);
                        }
                    }
                }
                WorkerMessage::NextTrack(path) => {
                    // Never replay a track from the no-repeat window, even if
                    // the assistant ignored the candidate list. If the
                    // assistant could not pick (offline, quota), keep the
                    // music going with another safe library track.
                    let blocked = self.auto_dj_blocked_paths();
                    let safe = path
                        .filter(|path| {
                            !blocked.contains(path)
                                && self.tracks.iter().any(|track| &track.path == path)
                        })
                        .or_else(|| self.auto_dj_fallback_track().map(|track| track.path));
                    let Some(path) = safe else {
                        continue;
                    };
                    let Some(track) = self.tracks.iter().find(|t| t.path == path) else {
                        continue;
                    };
                    let track = track.clone();
                    if let Err(e) = self.player.play_file(&track.path) {
                        self.player_tab.status = format!("재생할 수 없습니다: {e}");
                    } else {
                        self.player_tab.status = format!("AI가 다음 곡을 골랐습니다: {}", track.title);
                    }
                }
                WorkerMessage::AiChatDone(id, result) => {
                    if id != self.ai_request_id {
                        return;
                    }
                    self.ai_tab.busy = false;
                    match result {
                        Ok((planned, usage, model)) => {
                            self.apply_usage_info(&usage);
                            // Remember the model that actually worked.
                            if !model.is_empty() {
                                if let Some(account) = self.settings.default_account_mut() {
                                    if account.model != model {
                                        account.model = model.clone();
                                        let _ = self.settings.save();
                                        self.refresh_models();
                                    }
                                }
                            }

                            let mut lines: Vec<String> = Vec::new();
                            let mut downloads: Vec<(String, JobMode)> = Vec::new();
                            for item in planned {
                                let tag = match item.kind {
                                    providers::PlanKind::Video => "영상",
                                    providers::PlanKind::Music => "곡",
                                };
                                match item.skipped {
                                    Some(reason) => {
                                        lines.push(format!("· {} — {}", item.label, reason));
                                    }
                                    None => {
                                        lines.push(format!(
                                            "· {} ({tag}) — 다운로드 시작",
                                            item.label
                                        ));
                                        let mode = match item.kind {
                                            providers::PlanKind::Video => JobMode::Video,
                                            providers::PlanKind::Music => JobMode::Audio,
                                        };
                                        downloads.push((item.url, mode));
                                    }
                                }
                            }

                            if downloads.is_empty() {
                                lines.push("새로 받을 곡이 없습니다.".into());
                                self.ai_tab.status = "새로 받을 곡이 없습니다.".into();
                            } else {
                                self.ai_tab.status =
                                    format!("{}개를 다운로드합니다.", downloads.len());
                            }
                            self.ai_tab.messages.push(ChatMessage::assistant(lines.join("\n")));
                            self.ai_tab.last_picked =
                                downloads.first().map(|(url, _)| url.clone()).unwrap_or_default();
                            if !downloads.is_empty() {
                                self.start_job_list(&downloads);
                            }
                        }
                        Err(e) => {
                            // A rejected token means the login is gone (it was
                            // revoked or the grant expired). Clear it so the
                            // account shows "로그인 필요" again.
                            if is_auth_error(&e) {
                                if let Some(account) = self.settings.default_account_mut() {
                                    account.access_token.clear();
                                    account.refresh_token.clear();
                                    account.expires_at = 0;
                                }
                                let _ = self.settings.save();
                                self.refresh_models();
                                let message: String =
                                    "로그인이 만료되었습니다. 설정 탭에서 다시 로그인해주세요.".into();
                                self.ai_tab.status = message.clone();
                                self.ai_tab.messages.push(ChatMessage::assistant(message.clone()));
                                self.show_toast(&message, true);
                            } else {
                                let message = format!("요청을 처리하지 못했습니다: {e}");
                                self.ai_tab.status = message.clone();
                                self.ai_tab.messages.push(ChatMessage::assistant(message.clone()));
                                self.show_toast(&message, true);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Summary of chat-started downloads for the chat header.
    fn chat_download_activity(&self) -> Option<DownloadActivity> {
        let active: Vec<&Job> = self
            .jobs
            .iter()
            .filter(|job| {
                self.chat_jobs.contains_key(&job.id)
                    && matches!(job.status, JobStatus::Waiting | JobStatus::Running)
            })
            .collect();
        if active.is_empty() {
            return None;
        }
        let count = active.len();
        let percent = active.iter().map(|job| job.percent).sum::<f32>() / count as f32;
        let title = active
            .iter()
            .find(|job| job.status == JobStatus::Running)
            .or_else(|| active.first())
            .map(|job| {
                if job.title.is_empty() {
                    job.url.clone()
                } else {
                    job.title.clone()
                }
            })
            .unwrap_or_default();
        Some(DownloadActivity {
            title,
            percent,
            count,
        })
    }

    fn poll_login(&mut self) {
        // Take the handle out so we are not holding an immutable borrow of self
        // while we mutate the account list.
        let Some(handle) = self.login_handle.take() else {
            return;
        };
        let handle = Some(handle);

        loop {
            let event = match handle
                .as_ref()
                .and_then(|h| h.events.try_recv().ok())
            {
                Some(e) => e,
                None => break,
            };
            match event {
                LoginEvent::Started { kind } => {
                    self.settings_tab.login_message = format!("{} 로그인 중...", kind.label());
                    self.settings_tab.pending_login = Some(kind);
                }
                LoginEvent::OpenedBrowser { .. } => {
                    self.settings_tab.login_message = "브라우저에서 로그인을 완료해주세요.".into();
                }
                LoginEvent::Waiting => {
                    self.settings_tab.login_message = "로그인 대기 중...".into();
                }
                LoginEvent::Done {
                    kind,
                    ok,
                    message,
                    account,
                } => {
                    self.settings_tab.pending_login = None;
                    self.settings_tab.login_message = message.clone();
                    if ok {
                        if let Some(mut account) = account {
                            // Stable id so re-logging replaces the previous entry.
                            account.id = format!(
                                "{}:{}",
                                kind.slug(),
                                providers::oauth::base64_url_encode(account.account.as_bytes())
                            );
                            let account_id = account.id.clone();
                            self.settings.accounts.retain(|a| a.id != account.id);
                            self.settings.accounts.push(account);
                            // The account that was just signed in becomes the
                            // active one, so the AI downloader talks to it
                            // right away (Codex login -> Codex, Gemini login
                            // -> Gemini/Antigravity).
                            self.settings.default_account_id = account_id.clone();
                            self.ai_tab.selected_account = account_id.clone();
                            self.ai_tab.selected_model.clear();
                            let _ = self.settings.save();
                            self.refresh_models();
                            // Show the quota/quota info right away.
                            self.refresh_usage(&account_id);
                            self.show_toast("로그인 완료", false);
                        }
                    } else {
                        self.show_toast(&message, true);
                    }
                }
            }
        }

        self.login_handle = handle;
    }

    fn refresh_models(&mut self) {
        let mut result = Vec::new();
        for account in &self.settings.accounts {
            let Some(kind) = ProviderKind::from_slug(&account.kind) else {
                continue;
            };
            let models = providers::list_models(kind, account);
            result.push((account.id.clone(), models));
        }
        self.models_by_account = result;
    }

    /// Re-fetch the model list of a single account (from the provider API).
    fn refresh_models_for(&mut self, account_id: &str) {
        let Some(account) = self.settings.account(account_id).cloned() else {
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            return;
        };
        let models = providers::list_models(kind, &account);
        let count = models.len();
        self.models_by_account.retain(|(id, _)| id != account_id);
        self.models_by_account.push((account_id.to_string(), models));

        // Pick the first model when the account has none yet.
        if let Some(account) = self.settings.account_mut(account_id) {
            if account.model.is_empty() {
                if let Some((_, list)) = self.models_by_account.iter().find(|(id, _)| id == account_id) {
                    if let Some(first) = list.first() {
                        account.model = first.id.clone();
                    }
                }
            }
        }
        let _ = self.settings.save();

        if count == 0 {
            self.show_toast("모델 목록을 가져오지 못했습니다. 다시 로그인해주세요.", true);
        } else {
            self.show_toast(&format!("모델 {count}개를 불러왔습니다."), false);
        }
    }

    /// Ask the provider which models actually work for the account.
    fn probe_models_for(&mut self, account_id: &str) {
        let Some(account) = self.settings.account(account_id).cloned() else {
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            return;
        };
        let Some((_, models)) = self.models_by_account.iter().find(|(id, _)| id == account_id) else {
            return;
        };
        let models = models.clone();
        if models.is_empty() {
            self.show_toast("먼저 모델 목록을 새로고침해주세요.", true);
            return;
        }

        self.show_toast("모델 사용 가능 여부를 확인하는 중...", false);
        let tx = self.worker_tx.clone();
        let id = account_id.to_string();
        std::thread::spawn(move || {
            let probed = providers::probe_models(kind, &account, &models);
            let _ = tx.send(WorkerMessage::ProbedModels(id, probed));
        });
    }

    fn refresh_usage(&mut self, account_id: &str) {
        let Some(account) = self.settings.account(account_id).cloned() else {
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            return;
        };
        let tx = self.worker_tx.clone();
        let id = account_id.to_string();
        std::thread::spawn(move || {
            let text = match providers::fetch_usage(kind, &account) {
                Ok(info) => format_usage(&info),
                Err(e) => format!("사용량 조회 실패: {e}"),
            };
            let _ = tx.send(WorkerMessage::Usage(id, text));
        });
    }

    /// Store usage information reported by a chat request.
    fn apply_usage_info(&mut self, usage: &providers::UsageInfo) {
        let Some(account) = self.active_ai_account() else {
            return;
        };
        let id = account.id.clone();
        let text = format_usage(usage);
        self.usage_by_account.retain(|(uid, _)| uid != &id);
        self.usage_by_account.push((id, text));
    }

    /// Refresh OAuth access tokens that are about to expire.
    fn refresh_expiring_tokens(&mut self) {
        let now = updater::now_secs();
        let mut changed = false;

        for account in self.settings.accounts.iter_mut() {
            if !account.is_logged_in() {
                continue;
            }
            // API keys never expire.
            if !account.api_key.is_empty() {
                continue;
            }
            if account.expires_at > now + 120 {
                continue;
            }
            let Some(kind) = ProviderKind::from_slug(&account.kind) else {
                continue;
            };
            if providers::refresh_token(kind, account) {
                changed = true;
            }
        }

        if changed {
            let _ = self.settings.save();
        }
    }

    /// Start a new AI request. Older results are ignored from then on.
    fn next_request_id(&mut self) -> u64 {
        self.ai_request_id += 1;
        self.ai_request_id
    }

    /// Stop the running request (the late result is ignored).
    fn cancel_ai_request(&mut self) {
        self.ai_request_id += 1;
        self.ai_tab.busy = false;
        self.ai_busy_since = None;
        self.ai_tab.status = "요청을 취소했습니다.".into();
        self.ai_tab
            .messages
            .push(ChatMessage::assistant("요청을 취소했습니다."));
    }

    /// Start a request. The assistant is the DJ: it decides every action.
    fn start_ai_request(&mut self, prompt: &str) {
        if self.ai_tab.busy {
            return;
        }
        let Some(account) = self.active_ai_account() else {
            self.show_toast("연결된 AI 계정이 없습니다. 설정 탭에서 로그인해주세요.", true);
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.show_toast("지원하지 않는 계정입니다.", true);
            return;
        };

        self.ai_tab.messages.push(ChatMessage::user(prompt));
        self.ai_tab.last_prompt = prompt.to_string();
        self.ai_tab.busy = true;
        self.ai_tab.status = "AI가 생각하는 중...".into();

        let mut account = account;
        if account.kind == "gemini" {
            account.model = providers::gemini::DEFAULT_MODEL.to_string();
        } else if !self.ai_tab.selected_model.is_empty() {
            account.model = self.ai_tab.selected_model.clone();
        }

        let prompt = prompt.to_string();
        let library_summary = self.library_summary();
        let now_playing = self.now_playing_text();
        let tx = self.worker_tx.clone();
        let id = self.next_request_id();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                providers::plan_agent(kind, &account, &prompt, &library_summary, &now_playing)
            }))
            .unwrap_or_else(|_| {
                Err("요청 처리 중 오류가 발생했습니다.".to_string())
            });
            let _ = tx.send(WorkerMessage::AgentPlan(id, result));
        });
    }

    /// Execute the plan the assistant returned.
    fn run_agent_plan(&mut self, steps: Vec<providers::AgentStep>, reply: String) {
        // The conversation shows the assistant's reply first.
        if !reply.is_empty() {
            self.ai_tab.messages.push(ChatMessage::assistant(reply));
        }

        // A context map: step index -> resolved items (title, url, path).
        let mut context: std::collections::HashMap<String, Vec<(String, String)>> =
            std::collections::HashMap::new();
        let mut results: Vec<String> = Vec::new();
        let mut has_async = false;

        for step in &steps {
            match step.kind {
                providers::AgentStepKind::Download => {
                    let result = self.agent_download(step, &mut context);
                    results.push(result);
                }
                providers::AgentStepKind::Tidy => {
                    self.start_library_plan(&self.ai_tab.last_prompt.clone());
                    has_async = true;
                    results.push("파일 정리 계획을 만들었습니다.".into());
                }
                providers::AgentStepKind::Queue => {
                    self.start_queue_plan(&self.ai_tab.last_prompt.clone());
                    has_async = true;
                    results.push("재생 큐를 만드는 중...".into());
                }
                providers::AgentStepKind::Play => {
                    let result = self.agent_play(step, &mut context);
                    results.push(result);
                }
                providers::AgentStepKind::Pause => {
                    self.player.pause();
                    results.push("일시정지".into());
                }
                providers::AgentStepKind::Resume => {
                    self.player.play();
                    results.push("재생을 재개합니다.".into());
                }
                providers::AgentStepKind::Stop => {
                    self.player.stop();
                    results.push("정지했습니다.".into());
                }
                providers::AgentStepKind::Next => {
                    let queue = if self.player_tab.queue.is_empty() {
                        self.tracks.clone()
                    } else {
                        self.player_tab.queue.clone()
                    };
                    let mut view = ui::player_tab::PlayerTabView {
                        tracks: &self.tracks,
                        tree: &self.tree,
                        player: &mut self.player,
                        state: &mut self.player_tab,
                        queue,
                        on_open_folder: &self.settings.audio_root(),
                    };
                    view.play_next();
                    results.push("다음 곡".into());
                }
                providers::AgentStepKind::Previous => {
                    let queue = if self.player_tab.queue.is_empty() {
                        self.tracks.clone()
                    } else {
                        self.player_tab.queue.clone()
                    };
                    let mut view = ui::player_tab::PlayerTabView {
                        tracks: &self.tracks,
                        tree: &self.tree,
                        player: &mut self.player,
                        state: &mut self.player_tab,
                        queue,
                        on_open_folder: &self.settings.audio_root(),
                    };
                    view.play_previous();
                    results.push("이전 곡".into());
                }
                providers::AgentStepKind::Seek => {
                    self.player.seek(std::time::Duration::from_secs_f32(step.seconds.max(0.0)));
                    results.push(format!("{}초로 이동", step.seconds));
                }
                providers::AgentStepKind::Volume => {
                    self.player.set_volume(step.value.clamp(0.0, 1.0));
                    results.push(format!("볼륨 {}%", (step.value * 100.0).round()));
                }
                providers::AgentStepKind::QueueAdd => {
                    let added = self.agent_queue_add(step, &mut context);
                    results.push(added);
                }
                providers::AgentStepKind::QueueClear => {
                    self.player_tab.queue.clear();
                    results.push("큐를 비웠습니다.".into());
                }
                providers::AgentStepKind::AutoDj => {
                    self.player_tab.auto_dj = step.enabled;
                    if step.enabled {
                        results.push("자동 DJ 모드를 켰습니다. 곡이 끝나면 AI가 다음 곡을 고릅니다.".into());
                    } else {
                        results.push("자동 DJ 모드를 껐습니다.".into());
                    }
                }
                providers::AgentStepKind::SearchLibrary => {
                    let q = step.query.trim().to_lowercase();
                    let mut matches: Vec<(String, String)> = if q.is_empty() {
                        Vec::new()
                    } else {
                        self.tracks
                            .iter()
                            .filter(|track| {
                                let haystack =
                                    format!("{} {} {}", track.title, track.artist, track.path)
                                        .to_lowercase();
                                haystack.contains(&q)
                            })
                            .map(|track| (track.path.clone(), track.title.clone()))
                            .collect()
                    };
                    // No direct match: try the individual words of the mood.
                    if matches.is_empty() && !q.is_empty() {
                        let words: Vec<&str> = q
                            .split_whitespace()
                            .filter(|word| word.chars().count() >= 2)
                            .collect();
                        if !words.is_empty() {
                            matches = self
                                .tracks
                                .iter()
                                .filter(|track| {
                                    let haystack =
                                        format!("{} {}", track.title, track.artist).to_lowercase();
                                    words.iter().any(|word| haystack.contains(word))
                                })
                                .map(|track| (track.path.clone(), track.title.clone()))
                                .collect();
                        }
                    }
                    // Still nothing (e.g. "신나는 노래"): take a fresh sample
                    // of the library so the DJ always has something to play.
                    if matches.is_empty() && !self.tracks.is_empty() {
                        let total = self.tracks.len();
                        let start = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as usize)
                            .unwrap_or(0)
                            % total;
                        for offset in 0..total.min(20) {
                            let track = &self.tracks[(start + offset) % total];
                            matches.push((track.path.clone(), track.title.clone()));
                        }
                    }
                    let count = matches.len();
                    Self::remember_agent_items(&mut context, step, matches);
                    results.push(format!("라이브러리에서 '{}' 검색: {}곡", step.query, count));
                }
                providers::AgentStepKind::SearchYoutube => {
                    let ytdlp = converter::ytdlp_path("");
                    let limit = if step.limit == 0 { 3 } else { step.limit };
                    let items = match ytdlp {
                        Some(tool) => converter::search_youtube(&tool, &step.query, limit)
                            .into_iter()
                            .map(|(title, url)| (url, title))
                            .collect(),
                        None => Vec::new(),
                    };
                    let count = items.len();
                    Self::remember_agent_items(&mut context, step, items);
                    results.push(format!("YouTube에서 '{}' 검색: {}개", step.query, count));
                }
                providers::AgentStepKind::NowPlaying => {
                    results.push(self.now_playing_text());
                }
                providers::AgentStepKind::LibrarySummary => {
                    results.push(self.library_summary());
                }
                providers::AgentStepKind::None => {}
            }
        }

        // Auto DJ with nothing playing: start a song after all steps have run,
        // so a play or download step is never preempted.
        if self.player_tab.auto_dj
            && self.player.current_path().is_empty()
            && self.agent_autoplay_job.is_none()
        {
            let blocked = self.auto_dj_blocked_paths();
            let track = self
                .player_tab
                .queue
                .iter()
                .find(|track| !blocked.contains(&track.path))
                .cloned()
                .or_else(|| self.auto_dj_fallback_track());
            if let Some(track) = track {
                let _ = self.player.play_file(&track.path);
            }
        }

        if !results.is_empty() {
            self.ai_tab
                .messages
                .push(ChatMessage::assistant(results.join("\n")));
        }
        if !has_async {
            self.ai_tab.busy = false;
            self.ai_tab.status = "완료".into();
        }
    }

    /// Remember search results for later steps (and as "last").
    fn remember_agent_items(
        context: &mut HashMap<String, Vec<(String, String)>>,
        step: &providers::AgentStep,
        items: Vec<(String, String)>,
    ) {
        if items.is_empty() {
            return;
        }
        let key = if !step.id.is_empty() {
            step.id.clone()
        } else if !step.from.is_empty() {
            step.from.clone()
        } else {
            format!("r{}", context.len() + 1)
        };
        context.insert(key, items.clone());
        context.insert("last".to_string(), items);
    }

    /// Look up the target (path or URL) and title a step refers to.
    fn agent_lookup(
        &self,
        step: &providers::AgentStep,
        context: &HashMap<String, Vec<(String, String)>>,
    ) -> Option<(String, String)> {
        if !step.path.is_empty() {
            let title = step
                .path
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(&step.path)
                .to_string();
            return Some((step.path.clone(), title));
        }
        for key in [step.from.as_str(), "last"] {
            if key.is_empty() {
                continue;
            }
            if let Some(items) = context.get(key) {
                if items.is_empty() {
                    continue;
                }
                let index = step.index.min(items.len() - 1);
                return Some(items[index].clone());
            }
        }
        None
    }

    /// Resolve a step to (target, title), searching YouTube when needed.
    fn agent_resolve(
        &self,
        step: &providers::AgentStep,
        context: &HashMap<String, Vec<(String, String)>>,
    ) -> Result<(String, String), String> {
        if let Some(found) = self.agent_lookup(step, context) {
            return Ok(found);
        }
        if !step.query.trim().is_empty() {
            let ytdlp = converter::ytdlp_path("")
                .ok_or_else(|| "yt-dlp 를 찾을 수 없습니다. 설정에서 설치해주세요.".to_string())?;
            let candidates = converter::search_youtube(&ytdlp, step.query.trim(), 3);
            if let Some((title, url)) = candidates.into_iter().next() {
                return Ok((url, title));
            }
            return Err(format!(
                "YouTube에서 '{}'를 찾지 못했습니다.",
                step.query.trim()
            ));
        }
        Err("재생할 곡을 찾지 못했습니다.".to_string())
    }

    /// Queue a download job. `autoplay` plays the file when it finishes.
    fn enqueue_agent_download(
        &mut self,
        url: &str,
        title: &str,
        step: &providers::AgentStep,
        autoplay: bool,
    ) -> Result<usize, String> {
        // Never queue the same URL twice while it is still downloading.
        if self.jobs.iter().any(|job| {
            job.url == url && matches!(job.status, JobStatus::Waiting | JobStatus::Running)
        }) {
            return Err(format!("이미 다운로드 중입니다: {title}"));
        }
        let ytdlp = converter::ytdlp_path("")
            .ok_or_else(|| "yt-dlp 를 찾을 수 없습니다. 설정에서 설치해주세요.".to_string())?;
        let ffmpeg = converter::ffmpeg_path("");
        let mode = match step.kind_hint {
            providers::PlanKind::Video => JobMode::Video,
            _ => JobMode::Audio,
        };
        let save_path = match mode {
            JobMode::Audio => self.settings.audio_root(),
            JobMode::Video => self.settings.video_root(),
        };
        let options = JobOptions {
            mode,
            quality: self.convert_tab.quality.clone(),
            format: self.convert_tab.format.clone(),
            video_quality: self.convert_tab.video_quality.clone(),
            video_format: self.convert_tab.video_format.clone(),
            save_path,
        };

        let (job_tx, job_rx) = std::sync::mpsc::channel::<QueueEvent>();
        let worker_tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            while let Ok(event) = job_rx.recv() {
                if worker_tx.send(WorkerMessage::Queue(event)).is_err() {
                    break;
                }
            }
        });

        let id = self.next_job_id;
        self.next_job_id += 1;
        self.jobs.push(Job {
            id,
            url: url.to_string(),
            title: if title.is_empty() {
                url.to_string()
            } else {
                title.to_string()
            },
            status: JobStatus::Waiting,
            percent: 0.0,
            eta: String::new(),
            file_path: String::new(),
            options: options.clone(),
        });
        self.chat_jobs.insert(
            id,
            if title.is_empty() {
                url.to_string()
            } else {
                title.to_string()
            },
        );
        let cancel = Arc::new(Mutex::new(false));
        self.cancel_flags.insert(id, cancel.clone());
        if autoplay {
            self.agent_autoplay_job = Some(id);
        }

        let url = url.to_string();
        std::thread::spawn(move || {
            converter::run_job(
                id,
                &url,
                &options,
                &ytdlp,
                ffmpeg.as_deref(),
                job_tx,
                cancel,
            );
        });
        Ok(id)
    }

    /// Download the item a step refers to.
    fn agent_download(
        &mut self,
        step: &providers::AgentStep,
        context: &mut HashMap<String, Vec<(String, String)>>,
    ) -> String {
        let (target, title) = match self.agent_resolve(step, context) {
            Ok(found) => found,
            Err(e) => return e,
        };

        if !target.starts_with("http") {
            if step.autoplay {
                return self.play_local_agent_file(&target, &title);
            }
            return format!("이미 라이브러리에 있습니다: {title}");
        }

        match self.enqueue_agent_download(&target, &title, step, step.autoplay) {
            Ok(_) => {
                if step.autoplay {
                    format!("'{title}' 다운로드 중... 끝나면 자동으로 재생합니다.")
                } else {
                    format!("다운로드 시작: {title}")
                }
            }
            Err(e) => e,
        }
    }

    /// Play the item a step refers to (downloading first when needed).
    fn agent_play(
        &mut self,
        step: &providers::AgentStep,
        context: &mut HashMap<String, Vec<(String, String)>>,
    ) -> String {
        // "지금 곡 / 이 곡" refers to the current track, not a new search.
        let self_reference = [
            "지금 곡",
            "지금곡",
            "현재 곡",
            "현재곡",
            "이 곡",
            "이곡",
            "듣고 있는",
            "재생 중인",
            "방금 그 곡",
        ];
        let wants_current = self_reference
            .iter()
            .any(|word| step.query.contains(word))
            || (step.query.is_empty() && step.from.is_empty() && step.path.is_empty());
        if wants_current {
            let current = self.player.current_path().to_string();
            if !current.is_empty() {
                let title = current
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(&current)
                    .to_string();
                return self.play_local_agent_file(&current, &title);
            }
            return "재생 중인 곡이 없습니다. 먼저 곡을 골라주세요.".to_string();
        }

        let (target, title) = match self.agent_resolve(step, context) {
            Ok(found) => found,
            Err(e) => return e,
        };

        if target.starts_with("http") {
            return match self.enqueue_agent_download(&target, &title, step, true) {
                Ok(_) => format!("'{title}' 다운로드 중... 끝나면 자동으로 재생합니다."),
                Err(e) => e,
            };
        }
        self.play_local_agent_file(&target, &title)
    }

    fn play_local_agent_file(&mut self, path: &str, title: &str) -> String {
        if !std::path::Path::new(path).exists() {
            return format!("파일을 찾을 수 없습니다: {path}");
        }
        match self.player.play_file(path) {
            Ok(()) => {
                let note = format!("▶ 재생: {title}");
                self.player_tab.status = note.clone();
                self.ai_tab.status = note.clone();
                note
            }
            Err(e) => format!("재생할 수 없습니다: {e}"),
        }
    }

    /// Add an item to the play queue.
    fn agent_queue_add(
        &mut self,
        step: &providers::AgentStep,
        context: &mut HashMap<String, Vec<(String, String)>>,
    ) -> String {
        let (target, title) = match self.agent_resolve(step, context) {
            Ok(found) => found,
            Err(e) => return e,
        };

        if target.starts_with("http") {
            return match self.enqueue_agent_download(&target, &title, step, false) {
                Ok(id) => {
                    self.agent_queue_jobs.insert(id, title.clone());
                    format!("'{title}' 다운로드가 끝나면 큐에 추가합니다.")
                }
                Err(e) => e,
            };
        }

        if self.player_tab.queue.iter().any(|track| track.path == target) {
            return "이미 큐에 있습니다.".to_string();
        }
        let track = self
            .tracks
            .iter()
            .find(|track| track.path == target)
            .cloned()
            .unwrap_or_else(|| crate::library::Track {
                id: target.clone(),
                path: target.clone(),
                file_name: title.clone(),
                title: title.clone(),
                artist: String::new(),
                album: String::new(),
                ext: "mp3".into(),
                size: 0,
                modified_at: 0,
            });
        self.player_tab.queue.push(track);
        format!("큐에 추가: {title}")
    }

    /// A short description of the library (used by the assistant).
    fn library_summary(&self) -> String {
        let total = self.tracks.len();
        let mut artists: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut folders: Vec<String> = Vec::new();
        for track in &self.tracks {
            if !track.artist.is_empty() {
                *artists.entry(track.artist.clone()).or_insert(0) += 1;
            }
            let folder = track
                .path
                .rsplitn(2, '\\')
                .nth(1)
                .unwrap_or("")
                .to_string();
            if !folder.is_empty() && !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        let top_artists: Vec<String> = artists
            .iter()
            .rev()
            .take(8)
            .map(|(name, count)| format!("{name}({count})"))
            .collect();
        format!(
            "총 {}곡, 폴더: {}, 아티스트: {}",
            total,
            if folders.is_empty() {
                "없음".to_string()
            } else {
                folders.join(", ")
            },
            if top_artists.is_empty() {
                "없음".to_string()
            } else {
                top_artists.join(", ")
            }
        )
    }

    /// A short description of what is playing right now.
    fn now_playing_text(&self) -> String {
        if self.player.current_path().is_empty() {
            return "재생 중인 곡 없음".to_string();
        }
        format!(
            "{} ({})",
            self.player.current_path().rsplit('\\').next().unwrap_or(""),
            if self.player.is_playing() { "재생 중" } else { "정지" }
        )
    }
    fn start_library_plan(&mut self, prompt: &str) {
        let Some(account) = self.active_ai_account() else {
            self.show_toast("연결된 AI 계정이 없습니다. 설정 탭에서 로그인해주세요.", true);
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.show_toast("지원하지 않는 계정입니다.", true);
            return;
        };

        self.ai_tab.busy = true;
        self.ai_tab.status = "라이브러리를 정리하는 중...".into();

        let mut account = account;
        if account.kind == "gemini" {
            account.model = providers::gemini::DEFAULT_MODEL.to_string();
        } else if !self.ai_tab.selected_model.is_empty() {
            account.model = self.ai_tab.selected_model.clone();
        }

        // (path, file name) of every track.
        let files: Vec<(String, String)> = self
            .tracks
            .iter()
            .map(|track| (track.path.clone(), track.file_name.clone()))
            .collect();

        let prompt = prompt.to_string();
        let id = self.next_request_id();
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                providers::plan_library(kind, &account, &prompt, &files)
            }))
            .unwrap_or_else(|_| Err("정리 계획 생성 중 오류가 발생했습니다.".to_string()));
            let _ = tx.send(WorkerMessage::LibraryPlan(id, result));
        });
    }

    /// Apply the clean-up plan (tags, names, folders, duplicates).
    fn apply_library_plan(&mut self) {
        let plans = std::mem::take(&mut self.ai_tab.pending_tidy);
        if plans.is_empty() {
            return;
        }
        let Some(ffmpeg) = converter::ffmpeg_path(&self.settings.ffmpeg_path) else {
            self.show_toast("ffmpeg 이 없어 태그를 쓸 수 없습니다.", true);
            return;
        };

        let root = PathBuf::from(self.settings.audio_root());
        let results = library_ops::apply_plan(&ffmpeg, &root, &plans);

        let mut lines: Vec<String> = Vec::new();
        let mut changed = 0;
        for result in results {
            let name = result
                .target
                .as_ref()
                .and_then(|target| target.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or(&result.label)
                .to_string();
            if let Some(error) = result.error {
                lines.push(format!("· {} — {error}", result.label));
                continue;
            }
            changed += 1;
            if result.duplicate {
                lines.push(format!("· {} — 중복이라 '_중복' 폴더로 옮김", result.label));
            } else {
                lines.push(format!("· {} → {name}", result.label));
            }
        }

        self.ai_tab.messages.push(ChatMessage::assistant(format!(
            "{}개 파일을 정리했습니다.\n{}",
            changed,
            lines.join("\n")
        )));
        self.ai_tab.status = format!("{changed}개 파일 정리 완료");
        self.reload_library();
        self.show_toast(&format!("{changed}개 파일 정리 완료"), false);
    }

    /// Ask the assistant to build a play queue out of the library.
    fn start_queue_plan(&mut self, prompt: &str) {
        let Some(account) = self.active_ai_account() else {
            self.show_toast("연결된 AI 계정이 없습니다. 설정 탭에서 로그인해주세요.", true);
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.show_toast("지원하지 않는 계정입니다.", true);
            return;
        };

        self.ai_tab.busy = true;
        self.ai_tab.status = "큐를 만드는 중...".into();

        let mut account = account;
        if account.kind == "gemini" {
            account.model = providers::gemini::DEFAULT_MODEL.to_string();
        } else if !self.ai_tab.selected_model.is_empty() {
            account.model = self.ai_tab.selected_model.clone();
        }

        let candidates: Vec<(String, String)> = self
            .tracks
            .iter()
            .map(|track| (track.path.clone(), track.title.clone()))
            .collect();

        let prompt = prompt.to_string();
        let id = self.next_request_id();
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                providers::plan_queue(kind, &account, &prompt, &candidates)
            }))
            .unwrap_or_else(|_| Err("큐 생성 중 오류가 발생했습니다.".to_string()));
            let _ = tx.send(WorkerMessage::QueuePlan(id, result));
        });
    }

    /// Remember a track that started playing (newest last, no duplicates).
    fn remember_play(&mut self, path: &str) {
        // Keep enough history for the no-repeat window without growing forever.
        remember_recent_play(&mut self.recent_plays, path, AUTO_DJ_NO_REPEAT * 6);
    }

    /// Record a track change. A track counts as played once it starts.
    fn track_play_history(&mut self) {
        let current = self.player.current_path().to_string();
        if current == self.last_seen_path {
            return;
        }
        let previous = std::mem::replace(&mut self.last_seen_path, current.clone());
        if !previous.is_empty() {
            self.remember_play(&previous);
        }
        if !current.is_empty() {
            self.remember_play(&current);
        }
    }

    /// Paths auto DJ must avoid: the current track plus the last five plays.
    fn auto_dj_blocked_paths(&self) -> Vec<String> {
        blocked_recent_paths(
            &self.recent_plays,
            &self.player.current_path(),
            AUTO_DJ_NO_REPEAT,
        )
    }

    /// Pick a library track outside the no-repeat window (offline fallback).
    fn auto_dj_fallback_track(&self) -> Option<library::Track> {
        let blocked = self.auto_dj_blocked_paths();
        let current = self.player.current_path().to_string();
        let pick = |candidates: &[&library::Track]| -> Option<library::Track> {
            if candidates.is_empty() {
                return None;
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as usize)
                .unwrap_or(0);
            Some(candidates[now % candidates.len()].clone())
        };

        let strict: Vec<&library::Track> = self
            .tracks
            .iter()
            .filter(|track| !blocked.contains(&track.path))
            .collect();
        if let Some(track) = pick(&strict) {
            return Some(track);
        }
        // A library smaller than the window: at least avoid the current track.
        let relaxed: Vec<&library::Track> = self
            .tracks
            .iter()
            .filter(|track| track.path != current)
            .collect();
        if let Some(track) = pick(&relaxed) {
            return Some(track);
        }
        let all: Vec<&library::Track> = self.tracks.iter().collect();
        pick(&all)
    }

    /// Keep the music going when the assistant is not available.
    fn play_auto_dj_fallback(&mut self) {
        if let Some(track) = self.auto_dj_fallback_track() {
            if self.player.play_file(&track.path).is_ok() {
                self.player_tab.status = format!("AI 없이 다음 곡: {}", track.title);
            }
        }
    }

    /// Let the assistant pick the next song (auto DJ).
    fn start_auto_dj(&mut self) {
        // Auto DJ runs in its own thread: a chat request must not stop the
        // music. Without this the DJ would silently stop when the user is
        // talking to the assistant.
        let Some(account) = self.active_ai_account() else {
            self.play_auto_dj_fallback();
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.play_auto_dj_fallback();
            return;
        };

        let mut account = account;
        if account.kind == "gemini" {
            account.model = providers::gemini::DEFAULT_MODEL.to_string();
        }

        // The no-repeat window is based on what actually played, not on the
        // queue (the queue may be the whole library).
        let recent_titles: Vec<String> = self
            .recent_plays
            .iter()
            .rev()
            .take(AUTO_DJ_NO_REPEAT)
            .filter_map(|path| {
                self.tracks
                    .iter()
                    .find(|track| &track.path == path)
                    .map(|track| track.title.clone())
            })
            .collect();
        let last = self.player.current_path().to_string();
        let last_title = self
            .tracks
            .iter()
            .find(|track| track.path == last)
            .map(|track| track.title.clone())
            .unwrap_or_else(|| {
                last.rsplit(['\\', '/'])
                    .next()
                    .unwrap_or("")
                    .to_string()
            });
        let blocked = self.auto_dj_blocked_paths();
        let mut candidates: Vec<(String, String)> = self
            .tracks
            .iter()
            .filter(|track| !blocked.contains(&track.path))
            .map(|track| (track.path.clone(), track.title.clone()))
            .collect();
        if candidates.is_empty() {
            // A library smaller than the window: at least avoid the current track.
            candidates = self
                .tracks
                .iter()
                .filter(|track| track.path != last)
                .map(|track| (track.path.clone(), track.title.clone()))
                .collect();
        }
        if candidates.is_empty() {
            candidates = self
                .tracks
                .iter()
                .map(|track| (track.path.clone(), track.title.clone()))
                .collect();
        }
        if candidates.is_empty() {
            return;
        }

        let request = format!(
            "지금 마지막으로 들은 곡은 \"{last_title}\" 입니다. \
             최근에 들은 곡: {}. 이 곡들은 다시 고르지 마세요. \
             이 흐름에 이어서 듣기 좋은 곡을 1곡만 골라주세요.",
            if recent_titles.is_empty() {
                "없음".to_string()
            } else {
                recent_titles.join(", ")
            }
        );

        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let result = providers::plan_queue(kind, &account, &request, &candidates);
            let next = result
                .ok()
                .and_then(|(tracks, _, _)| tracks.first().map(|(path, _)| path.clone()));
            let _ = tx.send(WorkerMessage::NextTrack(next));
        });
    }
    /// Turn a free-form request into a list of songs and download them.
    /// Turn a free-form request into a list of items and download them.
    fn start_ai_download(&mut self, prompt: &str) {
        // Use whatever provider is signed in (default account first).
        let Some(account) = self.active_ai_account() else {
            self.show_toast("연결된 AI 계정이 없습니다. 설정 탭에서 로그인해주세요.", true);
            return;
        };
        let Some(kind) = ProviderKind::from_slug(&account.kind) else {
            self.show_toast("지원하지 않는 계정입니다.", true);
            return;
        };

        self.ai_tab.busy = true;
        self.ai_tab.status = "AI가 곡 목록을 만드는 중...".into();

        // Titles that are already in the music folder. Duplicate skipping is
        // always on, so a request never downloads a song twice.
        let existing: Vec<String> = self
            .tracks
            .iter()
            .map(|track| normalize_title(&track.title))
            .collect();

        let mut account = account;
        let account_model = if account.kind == "gemini" {
            // Gemini is pinned to the model verified against Code Assist.
            providers::gemini::DEFAULT_MODEL.to_string()
        } else if !self.ai_tab.selected_model.is_empty() {
            self.ai_tab.selected_model.clone()
        } else if !account.model.is_empty() {
            account.model.clone()
        } else {
            // Fall back to the first model the provider reports for this account.
            self.models_by_account
                .iter()
                .find(|(id, _)| id == &account.id)
                .and_then(|(_, list)| list.first())
                .map(|m| m.id.clone())
                .unwrap_or_default()
        };
        if !account_model.is_empty() {
            account.model = account_model;
        }

        let prompt = prompt.to_string();
        let id = self.next_request_id();
        let tx = self.worker_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(WorkerMessage::AiChatNote(
                "AI가 어떤 곡을 찾아야 할지 정리하는 중...".into(),
            ));

            let (items, usage, model) = match providers::plan_items(kind, &account, &prompt) {
                Ok(result) => result,
                Err(e) => {
                    let _ = tx.send(WorkerMessage::AiChatDone(id, Err(e)));
                    return;
                }
            };

            let _ = tx.send(WorkerMessage::AiChatNote(format!(
                "{}개를 찾았습니다. YouTube에서 찾는 중...",
                items.len()
            )));

            let Some(ytdlp) = converter::ytdlp_path("") else {
                let _ = tx.send(WorkerMessage::AiChatDone(
                    id,
                    Err("yt-dlp 를 찾을 수 없습니다. 변환 탭에서 설치해주세요.".into()),
                ));
                return;
            };

            let mut planned: Vec<PlannedItem> = Vec::new();
            let mut seen_ids: Vec<String> = Vec::new();
            let mut seen_titles: Vec<String> = Vec::new();

            for item in items.iter() {
                let query = item.search_query();
                if query.is_empty() {
                    continue;
                }
                let candidates = converter::search_youtube(&ytdlp, &query, 3);
                let Some((title, url)) = pick_best_match(&candidates, &item.title, item.kind) else {
                    planned.push(PlannedItem {
                        label: item.label(),
                        url: String::new(),
                        kind: item.kind,
                        skipped: Some("YouTube에서 찾지 못했습니다.".into()),
                    });
                    continue;
                };

                let id = video_id(&url);
                if !id.is_empty() && seen_ids.contains(&id) {
                    planned.push(PlannedItem {
                        label: title,
                        url,
                        kind: item.kind,
                        skipped: Some("같은 영상 중복이라 건너뜁니다.".into()),
                    });
                    continue;
                }
                seen_ids.push(id);

                let normalized = normalize_title(&title);
                if seen_titles.contains(&normalized) {
                    planned.push(PlannedItem {
                        label: title,
                        url,
                        kind: item.kind,
                        skipped: Some("같은 곡 중복이라 건너뜁니다.".into()),
                    });
                    continue;
                }
                seen_titles.push(normalized);

                if existing.contains(&normalize_title(&item.title)) {
                    planned.push(PlannedItem {
                        label: title,
                        url,
                        kind: item.kind,
                        skipped: Some("이미 있는 곡이라 건너뜁니다.".into()),
                    });
                    continue;
                }

                planned.push(PlannedItem {
                    label: title,
                    url,
                    kind: item.kind,
                    skipped: None,
                });
            }

            let _ = tx.send(WorkerMessage::AiChatDone(id, Ok((planned, usage, model))));
        });
    }

    fn check_update(&mut self) {
        self.update_state.checking = true;
        self.update_state.error.clear();
        self.update_state.message = "업데이트 확인 중...".into();

        match updater::fetch_latest() {
            Ok((version, url, assets)) => {
                self.update_state.latest_version = version.clone();
                self.update_state.release_url = url;
                self.update_state.update_available =
                    updater::is_newer(&version, &self.update_state.current_version);
                self.update_state.message = if self.update_state.update_available {
                    format!("새 버전 {version} 을 사용할 수 있습니다.")
                } else {
                    "최신 버전입니다.".into()
                };
                if self.update_state.update_available {
                    if let Some(asset) = updater::pick_asset(&assets).cloned() {
                        self.update_state.asset = Some(asset);
                    }
                }
            }
            Err(e) => {
                self.update_state.error = e;
                self.update_state.message = "업데이트 확인 실패".into();
            }
        }
        self.update_state.checking = false;
        self.settings.last_update_check_at = updater::now_secs();
        let _ = self.settings.save();
    }

    fn save(&mut self) {
        self.settings.recent_plays = self.recent_plays.clone();
        let _ = self.settings.save();
    }

    /// Download the new release and replace the running executable.
    fn apply_update(&mut self) {
        let Some(asset) = self.update_state.asset.clone() else {
            self.show_toast("설치할 업데이트 파일이 없습니다.", true);
            return;
        };
        self.update_state.message = "새 버전을 다운로드하는 중...".into();
        std::thread::spawn(move || {
            let _ = updater::download_and_apply(&asset);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{blocked_recent_paths, remember_recent_play};

    /// Full AI flow: search YouTube, let the provider pick a song, download it.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_picks_a_song_and_downloads_it() {
        let settings = crate::settings::Settings::load();
        let Some(mut account) = settings
            .accounts
            .iter()
            .find(|a| a.is_logged_in())
            .cloned()
        else {
            panic!("no signed-in account found in {}", crate::settings::Settings::config_path().display());
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        // The app refreshes the token on start-up; the test has to do it too.
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        println!("using account: {} ({})", account.name, account.kind);

        let ytdlp = crate::converter::ytdlp_path("").expect("yt-dlp not found");
        let ffmpeg = crate::converter::ffmpeg_path("");

        let candidates = crate::converter::search_youtube(&ytdlp, "아이유 밤편지", 5);
        assert!(!candidates.is_empty(), "yt-dlp search returned nothing");

        let (url, _usage, _model) =
            crate::providers::pick_song(kind, &account, "아이유 밤편지", &candidates)
                .expect("the provider did not pick a song");
        println!("picked: {url}");

        let dir = std::env::temp_dir().join("y2mp3-ai-download-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let options = crate::converter::JobOptions {
            mode: crate::converter::JobMode::Audio,
            quality: "192".into(),
            format: "mp3".into(),
            video_quality: "best".into(),
            video_format: "mp4".into(),
            save_path: dir.to_string_lossy().to_string(),
        };

        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::Mutex::new(false));
        crate::converter::run_job(
            1,
            &url,
            &options,
            &ytdlp,
            ffmpeg.as_deref(),
            tx,
            cancel,
        );

        let mut finished = false;
        while let Ok(event) = rx.recv_timeout(std::time::Duration::from_secs(240)) {
            match event.status {
                crate::converter::JobStatus::Done => {
                    finished = true;
                    println!("downloaded: {}", event.file_path);
                }
                crate::converter::JobStatus::Error(error) => panic!("download failed: {error}"),
                _ => {}
            }
        }
        assert!(finished, "the download never finished");
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert!(!files.is_empty(), "no file was written");
    }

    /// The chat flow: request -> song plan -> YouTube search.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_chat_turns_a_request_into_songs() {
        let settings = crate::settings::Settings::load();
        // Use the account the app would use (the default one).
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        // The app refreshes the token on start-up; the test has to do it too.
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }
        println!("using account: {} ({})", account.name, account.kind);

        let request = "J-POP 노래중 스파이에어 은혼 노래 중복안되게 받아줘.";
        let (items, usage, model) = crate::providers::plan_items(kind, &account, request)
            .expect("the provider did not plan any songs");
        println!("plan ({}):", items.len());
        for item in &items {
            println!("  - {:?} {} / {}", item.kind, item.artist, item.title);
        }
        println!("usage: {} (model {})", usage.detail, model);
        assert!(!items.is_empty());

        let ytdlp = crate::converter::ytdlp_path("").expect("yt-dlp not found");
        for item in items.iter().take(2) {
            let candidates = crate::converter::search_youtube(&ytdlp, &item.search_query(), 3);
            println!("  query '{}' -> {} results", item.search_query(), candidates.len());
            assert!(!candidates.is_empty(), "no youtube result for {}", item.search_query());
        }
    }

    /// A video request has to end up as video downloads.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_chat_understands_video_requests() {
        let settings = crate::settings::Settings::load();
        // Use the account the app would use (the default one).
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        // The app refreshes the token on start-up; the test has to do it too.
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let request = "현재 유튜브에서 가장 핫한 트렌드한 영상 받아줘";
        let (items, _usage, _model) = crate::providers::plan_items(kind, &account, request)
            .expect("the provider did not plan anything");
        println!("plan ({}):", items.len());
        for item in &items {
            println!("  - {:?} query='{}' {}", item.kind, item.search_query(), item.title);
        }
        assert!(!items.is_empty());
    }

    /// A video request has to end up as an mp4 download.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_chat_downloads_a_video() {
        let settings = crate::settings::Settings::load();
        // Use the account the app would use (the default one).
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        // The app refreshes the token on start-up; the test has to do it too.
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let request = "현재 유튜브에서 가장 핫한 트렌드한 영상 받아줘";
        let (items, _usage, _model) = crate::providers::plan_items(kind, &account, request)
            .expect("the provider did not plan anything");
        println!("plan ({}):", items.len());
        for item in &items {
            println!("  - {:?} query='{}'", item.kind, item.search_query());
        }
        assert!(!items.is_empty());

        let ytdlp = crate::converter::ytdlp_path("").expect("yt-dlp not found");
        let ffmpeg = crate::converter::ffmpeg_path("");

        let item = items
            .iter()
            .find(|item| item.kind == crate::providers::PlanKind::Video)
            .or_else(|| items.first())
            .expect("no item");

        let candidates = crate::converter::search_youtube(&ytdlp, &item.search_query(), 3);
        assert!(!candidates.is_empty(), "no youtube result");
        let (title, url) = candidates.first().cloned().unwrap();
        println!("downloading video: {title} -> {url}");

        let dir = std::env::temp_dir().join("y2mp3-video-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let options = crate::converter::JobOptions {
            mode: crate::converter::JobMode::Video,
            quality: "192".into(),
            format: "mp3".into(),
            video_quality: "best".into(),
            video_format: "mp4".into(),
            save_path: dir.to_string_lossy().to_string(),
        };

        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::Mutex::new(false));
        crate::converter::run_job(
            1,
            &url,
            &options,
            &ytdlp,
            ffmpeg.as_deref(),
            tx,
            cancel,
        );

        let mut finished = false;
        while let Ok(event) = rx.recv_timeout(std::time::Duration::from_secs(300)) {
            match event.status {
                crate::converter::JobStatus::Done => {
                    finished = true;
                    println!("downloaded: {}", event.file_path);
                }
                crate::converter::JobStatus::Error(error) => panic!("download failed: {error}"),
                _ => {}
            }
        }
        assert!(finished, "the download never finished");

        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert!(!files.is_empty(), "no file was written");
        for file in &files {
            let ext = file
                .path()
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            println!("  file: {:?} ({} bytes)", file.file_name(), file.metadata().unwrap().len());
            assert!(
                ext == "mp4" || ext == "webm" || ext == "mkv",
                "expected a video file, got {ext}"
            );
        }
    }

    /// The assistant cleans up a real (small) library.
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access, ffmpeg and a signed-in provider"]
    fn ai_tidies_the_library() {
        let settings = crate::settings::Settings::load();
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let ffmpeg = crate::converter::ffmpeg_path("").expect("ffmpeg not found");

        // A small library with two copies of the same song.
        let dir = std::env::temp_dir().join("y2mp3-tidy-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, freq) in [
            ("IU - 밤편지 (밤편지).mp3", 440.0),
            ("iu 밤편지 copy.mp3", 880.0),
            ("Meet Her At The Love Parade.mp3", 660.0),
        ] {
            let out = dir.join(name);
            let status = crate::converter::hidden_command(&ffmpeg)
                .args([
                    "-y",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency={freq}:duration=1"),
                ])
                .arg(&out)
                .status()
                .expect("ffmpeg failed");
            assert!(status.success(), "could not create {name}");
        }

        let files: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| {
                let path = entry.path();
                (
                    path.to_string_lossy().to_string(),
                    path.file_name().unwrap_or_default().to_string_lossy().to_string(),
                )
            })
            .collect();
        println!("library ({} files):", files.len());
        for (_, name) in &files {
            println!("  - {name}");
        }

        // The assistant plans the clean-up.
        let (plans, _usage, _model) = crate::providers::plan_library(
            kind,
            &account,
            "파일명을 '가수 - 제목' 으로 정리하고 태그(가수/앨범/장르/무드/언어)를 채워줘. 같은 곡이 있으면 중복 표시해줘.",
            &files,
        )
        .expect("the assistant did not plan anything");
        println!("plan ({}):", plans.len());
        for plan in &plans {
            println!(
                "  - {} -> {} [{}] dup={}",
                plan.path,
                plan.file_name(),
                plan.folder,
                plan.duplicate_of
            );
        }
        assert!(!plans.is_empty());

        // The app applies the plan (same code path as the UI).
        let results = crate::library_ops::apply_plan(&ffmpeg, &dir, &plans);
        for result in &results {
            println!(
                "  applied: {} -> {:?} dup={} err={:?}",
                result.label, result.target, result.duplicate, result.error
            );
        }

        // The result: renamed files, tags written, duplicates moved aside.
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push(path);
                }
            }
        }

        let mut all = Vec::new();
        walk(&dir, &mut all);
        let ffprobe = crate::deps::find("ffprobe.exe", "");
        let mut tagged = 0;
        let mut duplicates = 0;
        for path in &all {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            println!("  file: {name}");
            if name.contains("_중복") || path.to_string_lossy().contains("_중복") {
                duplicates += 1;
            }
            if let Some(ffprobe) = &ffprobe {
                let output = crate::converter::hidden_command(ffprobe)
                    .args([
                        "-v",
                        "quiet",
                        "-print_format",
                        "json",
                        "-show_format",
                        path.to_str().unwrap(),
                    ])
                    .output()
                    .unwrap();
                let text = String::from_utf8_lossy(&output.stdout).to_string();
                if text.contains("\"title\"") || text.contains("\"artist\"") {
                    tagged += 1;
                    println!("    tags: {}", text.replace('\n', " "));
                }
            }
        }
        println!(
            "files={} tagged={} duplicates={}",
            all.len(),
            tagged,
            duplicates
        );
        assert!(all.len() >= 3, "the library lost files");
        assert!(tagged >= 1, "no tags were written");

        let _ = std::fs::remove_dir_all(&dir);
    }


    /// The assistant plans a full interaction (DJ mode).
    ///
    /// Run with: `cargo test --release -- --ignored --nocapture`
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_agent_controls_the_player() {
        let settings = crate::settings::Settings::load();
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let summary = "총 40곡, 폴더: AI, JPOP, ZARD, ...";
        let now_playing = "재생 중인 곡 없음";

        // "프리텐더 받고 틀어줘"
        let (steps, reply, _usage, _model) = crate::providers::plan_agent(
            kind,
            &account,
            "프리텐더 받고 틀어줘",
            summary,
            now_playing,
        )
        .expect("the assistant did not plan anything");
        println!("reply: {reply}");
        println!("steps ({}):", steps.len());
        for step in &steps {
            println!("  - {:?}", step.kind);
        }
        assert!(!steps.is_empty(), "no steps returned");
        assert!(
            steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::SearchYoutube)
                || steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::Play),
            "expected at least one search or play step"
        );

        // "기분 꿀꿀한데 신나는 노래 틀어줘 그리고 자동 추천으로 계속 틀어줘"
        let (steps, reply, ..) = crate::providers::plan_agent(
            kind,
            &account,
            "기분 꿀꿀한데 신나는 노래 틀어줘 그리고 자동 추천으로 계속 틀어줘",
            summary,
            now_playing,
        )
        .expect("the assistant did not plan anything");
        println!("reply: {reply}");
        println!("steps ({}):", steps.len());
        for step in &steps {
            println!("  - {:?}", step.kind);
        }
        assert!(!steps.is_empty(), "no steps returned");
        assert!(
            steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::AutoDj),
            "expected an auto_dj step"
        );

        // "캐치캐치 받아줘" must actually download something.
        let (steps, reply, ..) = crate::providers::plan_agent(
            kind,
            &account,
            "캐치캐치 받아줘",
            summary,
            now_playing,
        )
        .expect("the assistant did not plan anything");
        println!("reply: {reply}");
        for step in &steps {
            println!("  - {:?} {:?}", step.kind, step.query);
        }
        assert!(
            steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::Download),
            "a download request must produce a download step"
        );

        // "프리텐더 받으라고" must download too (it used to only search).
        let (steps, reply, ..) = crate::providers::plan_agent(
            kind,
            &account,
            "프리텐더 받으라고",
            summary,
            now_playing,
        )
        .expect("the assistant did not plan anything");
        println!("reply: {reply}");
        for step in &steps {
            println!("  - {:?} {:?}", step.kind, step.query);
        }
        assert!(
            steps.iter().any(|s| s.kind == crate::providers::AgentStepKind::Download),
            "a download request must produce a download step"
        );
    }

    /// Natural-language variations that do not use the exact example phrases.
    #[test]
    #[ignore = "requires network access and a signed-in provider"]
    fn ai_agent_understands_varied_phrasing() {
        let settings = crate::settings::Settings::load();
        let Some(mut account) = settings
            .default_account()
            .filter(|a| a.is_logged_in())
            .cloned()
            .or_else(|| settings.accounts.iter().find(|a| a.is_logged_in()).cloned())
        else {
            panic!("no signed-in account found");
        };
        let Some(kind) = crate::providers::ProviderKind::from_slug(&account.kind) else {
            panic!("unknown provider kind");
        };
        if account.expires_at <= crate::providers::gemini::now_secs() + 120 {
            crate::providers::refresh_token(kind, &mut account);
        }
        if account.kind == "gemini" {
            account.model = crate::providers::gemini::DEFAULT_MODEL.to_string();
        }

        let summary = "총 40곡, 폴더: AI, JPOP, ZARD, ...";
        let now_playing = "재생 중인 곡 없음";
        let prompts = [
            "지금 듣는 거 볼륨 좀 줄이고 30초 뒤로 돌려줘",
            "이 곡 별로야 다음 곡",
            "방금 그 노래 뭐야?",
            "조용한 카페 분위기로 계속 틀어줘",
            "운동할 때 듣기 좋은 신나는 노래 5개 큐에 넣어줘",
            "어제 라디오에서 들은 잔잔한 여자 발라드 틀어줘",
            "프리텐더 말고 다른 일본 노래 받아줘",
            "정리하지 말고 그냥 지금 곡 틀어줘",
            "2곡만 찾아서 받아줘",
        ];

        let mut results: std::collections::HashMap<&str, Vec<crate::providers::AgentStep>> =
            std::collections::HashMap::new();
        for prompt in prompts {
            let (steps, reply, ..) = crate::providers::plan_agent(
                kind,
                &account,
                prompt,
                summary,
                now_playing,
            )
            .expect("the assistant did not plan anything");
            println!("\n[{prompt}]");
            println!("  reply: {reply}");
            for step in &steps {
                println!(
                    "  - {:?} query={:?} from={:?} index={} autoplay={}",
                    step.kind, step.query, step.from, step.index, step.autoplay
                );
            }
            results.insert(prompt, steps);
        }

        let steps_for = |prompt: &str| -> &Vec<crate::providers::AgentStep> {
            results.get(prompt).expect("prompt was planned")
        };

        // Clear control commands must not turn into playback.
        let steps = steps_for("지금 듣는 거 볼륨 좀 줄이고 30초 뒤로 돌려줘");
        assert!(steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Volume));
        assert!(steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Seek));

        let steps = steps_for("이 곡 별로야 다음 곡");
        assert!(steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Next));

        let steps = steps_for("방금 그 노래 뭐야?");
        assert!(!steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Play));
        assert!(!steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::Download));

        let steps = steps_for("조용한 카페 분위기로 계속 틀어줘");
        assert!(steps
            .iter()
            .any(|s| s.kind == crate::providers::AgentStepKind::AutoDj));

        let steps = steps_for("운동할 때 듣기 좋은 신나는 노래 5개 큐에 넣어줘");
        let queue_adds: Vec<&crate::providers::AgentStep> = steps
            .iter()
            .filter(|s| s.kind == crate::providers::AgentStepKind::QueueAdd)
            .collect();
        assert!(
            !queue_adds.is_empty()
                || steps
                    .iter()
                    .any(|s| s.kind == crate::providers::AgentStepKind::Queue)
        );
        let mut indices: Vec<usize> = queue_adds.iter().map(|s| s.index).collect();
        indices.sort_unstable();
        indices.dedup();
        assert_eq!(
            indices.len(),
            queue_adds.len(),
            "queue adds must use distinct indices"
        );

        let steps = steps_for("2곡만 찾아서 받아줘");
        let downloads: Vec<&crate::providers::AgentStep> = steps
            .iter()
            .filter(|s| s.kind == crate::providers::AgentStepKind::Download)
            .collect();
        assert!(!downloads.is_empty(), "expected a download");
        let mut indices: Vec<usize> = downloads.iter().map(|s| s.index).collect();
        indices.sort_unstable();
        indices.dedup();
        assert_eq!(
            indices.len(),
            downloads.len(),
            "downloads must use distinct indices"
        );
    }

    #[test]
    fn auto_dj_avoids_the_last_five_plays() {
        let mut recent = Vec::new();
        for i in 0..8 {
            remember_recent_play(&mut recent, &format!("track{i}"), 30);
        }
        let blocked = blocked_recent_paths(&recent, "track8", 5);

        // The current track and the last five plays are blocked.
        for i in 3..8 {
            assert!(
                blocked.contains(&format!("track{i}")),
                "track{i} must not repeat yet"
            );
        }
        assert!(blocked.contains(&"track8".to_string()));
        // Older plays are allowed again.
        assert!(!blocked.contains(&"track2".to_string()));
    }

    #[test]
    fn recent_plays_have_no_duplicates() {
        let mut recent = Vec::new();
        remember_recent_play(&mut recent, "a", 30);
        remember_recent_play(&mut recent, "b", 30);
        remember_recent_play(&mut recent, "a", 30);
        assert_eq!(recent, vec!["b".to_string(), "a".to_string()]);
    }

    #[test]
    fn recent_plays_are_capped() {
        let mut recent = Vec::new();
        for i in 0..40 {
            remember_recent_play(&mut recent, &format!("t{i}"), 30);
        }
        assert_eq!(recent.len(), 30);
        assert_eq!(recent.first().unwrap(), "t10");
        assert_eq!(recent.last().unwrap(), "t39");
    }

    #[test]
    fn codex_usage_payload_is_parsed() {
        // Real payload shape returned by chatgpt.com/backend-api/codex/usage
        let payload = serde_json::json!({
            "user_id": "user-123",
            "email": "someone@example.com",
            "plan_type": "free",
            "rate_limit": {
                "allowed": true,
                "limit_reached": false,
                "primary_window": {
                    "used_percent": 99,
                    "limit_window_seconds": 2592000,
                    "reset_after_seconds": 1536318,
                    "reset_at": 1795835805
                },
                "secondary_window": null
            },
            "credits": { "has_credits": false, "balance": null }
        });

        let usage = crate::providers::codex::parse_usage_json(&payload);
        assert_eq!(usage.used_percent, Some(99.0));
        assert!(usage.plan.contains("free"));
        assert!(usage.detail.contains("30일 창"));
        assert!(usage.detail.contains("사용률 99%"));
        assert!(usage.resets_at.is_some());
    }
}
fn models_len(app: &YtMp3App, id: &str) -> usize {
    app.models_by_account
        .iter()
        .find(|(uid, _)| uid == id)
        .map(|(_, list)| list.len())
        .unwrap_or(0)
}

/// Format a usage snapshot into a single readable line.
fn format_usage(info: &providers::UsageInfo) -> String {
    let mut parts: Vec<String> = Vec::new();

    if !info.plan.is_empty() {
        parts.push(info.plan.clone());
    }
    if let Some(pct) = info.used_percent {
        parts.push(format!("사용률 {pct:.0}%"));
    }
    if let Some(reset) = &info.resets_at {
        if !reset.is_empty() {
            parts.push(reset.clone());
        }
    }
    if !info.detail.is_empty() {
        parts.push(info.detail.clone());
    }

    if parts.is_empty() {
        "사용량 정보 없음".to_string()
    } else {
        parts.join(" · ")
    }
}

impl eframe::App for YtMp3App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.player.tick();
        // Remember what actually played so auto DJ can avoid repeats.
        self.track_play_history();
        self.poll_workers();
        self.poll_login();
        self.refresh_expiring_tokens();

        // Auto DJ: when the track ends the assistant picks the next one.
        if self.player_tab.auto_dj && self.player.take_finished() {
            self.start_auto_dj();
        }

        // Watchdog: a request that never answers must not block the app.
        if self.ai_tab.busy {
            let since = self.ai_busy_since.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_secs(240) {
                self.ai_request_id += 1;
                self.ai_tab.busy = false;
                self.ai_busy_since = None;
                let message = "요청이 너무 오래 걸려 중단했습니다. 다시 시도해보세요.".to_string();
                self.ai_tab.status = message.clone();
                self.ai_tab
                    .messages
                    .push(ChatMessage::assistant(message.clone()));
                self.show_toast(&message, true);
            }
        } else {
            self.ai_busy_since = None;
        }

        // Background work is polled from a timer so the UI stays responsive.
        ctx.request_repaint_after(Duration::from_millis(200));

        // A collapsible sidebar is the main navigation. When it is closed a
        // compact top bar keeps the toggle and the current screen visible.
        let mut sidebar_toggle: Option<bool> = None;
        if self.sidebar_open {
            egui::SidePanel::left("sidebar")
                .resizable(false)
                .exact_width(190.0)
                .show(ctx, |ui| {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("YT MP3").heading());
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if ui
                                    .small_button("«")
                                    .on_hover_text("사이드바 접기")
                                    .clicked()
                                {
                                    sidebar_toggle = Some(false);
                                }
                            },
                        );
                    });
                    ui.label(
                        egui::RichText::new("AI Music Player")
                            .small()
                            .color(egui::Color32::GRAY),
                    );
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(8.0);

                    let items = [
                        (Tab::Home, "Chat", "AI DJ와 대화 (Home)"),
                        (Tab::Player, "Player", "플레이어와 라이브러리"),
                        (Tab::Downloader, "Downloader", "MP3 · 동영상 변환과 작업 큐"),
                        (Tab::Settings, "Settings", "계정과 앱 설정"),
                    ];
                    for (tab, label, hint) in items {
                        let selected = self.tab == tab;
                        let text = if selected {
                            egui::RichText::new(label).strong().size(15.0)
                        } else {
                            egui::RichText::new(label).size(15.0)
                        };
                        if ui
                            .add_sized(
                                [ui.available_width(), 34.0],
                                egui::SelectableLabel::new(selected, text),
                            )
                            .on_hover_text(hint)
                            .clicked()
                        {
                            self.tab = tab;
                        }
                        ui.add_space(2.0);
                    }

                    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "v{}",
                                self.update_state.current_version
                            ))
                            .small()
                            .color(egui::Color32::GRAY),
                        );
                    });
                });
        } else {
            egui::TopBottomPanel::top("topbar").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button("☰")
                        .on_hover_text("사이드바 열기")
                        .clicked()
                    {
                        sidebar_toggle = Some(true);
                    }
                    ui.heading(match self.tab {
                        Tab::Home => "Home",
                        Tab::Player => "Player",
                        Tab::Downloader => "Downloader",
                        Tab::Settings => "Settings",
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(format!("v{}", self.update_state.current_version));
                    });
                });
            });
        }
        if let Some(open) = sidebar_toggle {
            self.sidebar_open = open;
        }

        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Player => {
                let queue = if self.player_tab.queue.is_empty() {
                    self.tracks.clone()
                } else {
                    self.player_tab.queue.clone()
                };
                let mut view = PlayerTabView {
                    tracks: &self.tracks,
                    tree: &self.tree,
                    player: &mut self.player,
                    state: &mut self.player_tab,
                    queue,
                    on_open_folder: &self.settings.audio_root(),
                };
                view.show(ui);
            }
            Tab::Home => {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.heading("Home");
                    ui.label(
                        egui::RichText::new("AI DJ와 대화하듯 음악을 찾고, 받고, 틀어보세요.")
                            .small()
                            .color(egui::Color32::GRAY),
                    );
                });
                ui.add_space(4.0);
                ui.separator();
                // ---- AI chat (the main experience) ---------------------
                let accounts = self
                    .settings
                    .accounts
                    .iter()
                    .map(|a| (a.id.clone(), a.name.clone(), a.is_logged_in()))
                    .collect::<Vec<_>>();
                // Auto-select the default account (or the first signed-in one)
                // so the account/model combos are never empty on start-up.
                let selected_missing = self.ai_tab.selected_account.is_empty()
                    || !accounts
                        .iter()
                        .any(|(id, _, _)| id == &self.ai_tab.selected_account);
                if selected_missing {
                    let default_id = self.settings.default_account_id.clone();
                    let fallback = if accounts.iter().any(|(id, _, _)| id == &default_id) {
                        default_id
                    } else {
                        accounts
                            .iter()
                            .find(|(_, _, logged)| *logged)
                            .map(|(id, _, _)| id.clone())
                            .or_else(|| accounts.first().map(|(id, _, _)| id.clone()))
                            .unwrap_or_default()
                    };
                    self.ai_tab.selected_account = fallback;
                    self.ai_tab.selected_model.clear();
                }
                let models = self
                    .models_by_account
                    .iter()
                    .find(|(id, _)| *id == self.ai_tab.selected_account)
                    .map(|(_, list)| list.clone())
                    .unwrap_or_default();
                // Name the provider that is used automatically.
                let active_provider = self
                    .settings
                    .account(&self.ai_tab.selected_account)
                    .map(|account| match account.kind.as_str() {
                        "gemini" => "Gemini (Antigravity)".to_string(),
                        "codex" => "Codex (ChatGPT)".to_string(),
                        "claude" => "Claude".to_string(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                // Keep the combo on a model that actually exists for this
                // account (e.g. after switching from Gemini to Codex).
                if self.ai_tab.selected_model.is_empty()
                    || !models
                        .iter()
                        .any(|m| m.id == self.ai_tab.selected_model)
                {
                    self.ai_tab.selected_model =
                        models.first().map(|m| m.id.clone()).unwrap_or_default();
                }
                let download_activity = self.chat_download_activity();
                let mut view = AiTabView {
                    state: &mut self.ai_tab,
                    accounts,
                    models,
                    usage_by_account: &self.usage_by_account,
                    active_provider,
                    download_activity,
                };
                for action in view.show(ui) {
                    match action {
                        AiAction::Send(prompt) => self.start_ai_request(&prompt),
                        AiAction::ApplyTidy => self.apply_library_plan(),
                        AiAction::Cancel => self.cancel_ai_request(),
                        AiAction::RefreshUsage => {
                            // Refresh the usage of the account that is
                            // currently selected in the combo.
                            let selected = self.ai_tab.selected_account.clone();
                            let id = if self.settings.account(&selected).is_some() {
                                Some(selected)
                            } else {
                                self.settings.default_account().map(|a| a.id.clone())
                            };
                            if let Some(id) = id {
                                self.refresh_usage(&id);
                            }
                        }
                    }
                }

            }
            Tab::Downloader => {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.heading("Downloader");
                    ui.label(
                        egui::RichText::new(
                            "URL을 붙여넣어 MP3 · 동영상으로 저장하고 작업 큐를 확인하세요.",
                        )
                        .small()
                        .color(egui::Color32::GRAY),
                    );
                });
                ui.add_space(4.0);
                ui.separator();

                let deps_ready = self.deps_ready();
                let mut view = ConvertTabView {
                    state: &mut self.convert_tab,
                    jobs: &self.jobs,
                    deps_ready,
                    tool_status: &self.tool_status,
                    installing: self.installing_tool.as_deref(),
                };
                for action in view.show(ui) {
                    match action {
                        ConvertAction::Convert(urls, mode) => self.start_jobs(&urls, mode),
                        ConvertAction::Cancel(id) => {
                            self.chat_jobs.remove(&id);
                            if let Some(flag) = self.cancel_flags.get(&id) {
                                if let Ok(mut guard) = flag.lock() {
                                    *guard = true;
                                }
                            }
                        }
                        ConvertAction::Clear => {
                            self.jobs.clear();
                            self.cancel_flags.clear();
                            self.chat_jobs.clear();
                        }
                        ConvertAction::InstallTool(what) => self.install_tool(what),
                    }
                }
            }
            Tab::Settings => {
                let mut view = SettingsTabView {
                    state: &mut self.settings_tab,
                    accounts: &self.settings.accounts,
                    default_account_id: &self.settings.default_account_id,
                    music_path: &mut self.settings.music_path,
                    video_path: &mut self.settings.video_path,
                    auto_update: &mut self.settings.auto_update_enabled,
                    update_state: &self.update_state,
                    models_by_account: &self.models_by_account,
                    usage_by_account: &self.usage_by_account,
                };
                for action in view.show(ui) {
                    match action {
                        SettingsAction::Login(kind) => {
                            self.settings_tab.pending_login = Some(kind);
                            self.login_handle = Some(providers::start_login(kind));
                        }
                        SettingsAction::ConnectGeminiKey(key) => {
                            self.settings_tab.login_message =
                                "Gemini API 키를 확인하는 중...".into();
                            let tx = self.worker_tx.clone();
                            std::thread::spawn(move || {
                                let _ = tx.send(WorkerMessage::GeminiKey(
                                    providers::gemini::login_with_key(&key),
                                ));
                            });
                        }
                        SettingsAction::Logout(id) => {
                            if let Some(account) = self.settings.account_mut(&id) {
                                account.access_token.clear();
                                account.refresh_token.clear();
                                account.expires_at = 0;
                                if account.kind == "gemini" {
                                    providers::gemini::reset_cache();
                                }
                            }
                            self.save();
                        }
                        SettingsAction::Delete(id) => {
                            self.settings.accounts.retain(|a| a.id != id);
                            providers::gemini::reset_cache();
                            if self.settings.default_account_id == id {
                                self.settings.default_account_id = self
                                    .settings
                                    .accounts
                                    .iter()
                                    .find(|a| a.is_logged_in())
                                    .map(|a| a.id.clone())
                                    .unwrap_or_default();
                            }
                            self.models_by_account.retain(|(aid, _)| *aid != id);
                            self.usage_by_account.retain(|(aid, _)| *aid != id);
                            self.save();
                        }
                        SettingsAction::SetDefault(id) => {
                            self.settings.default_account_id = id;
                            self.save();
                        }
                        SettingsAction::SetModel(id, model) => {
                            if let Some(account) = self.settings.account_mut(&id) {
                                account.model = model;
                            }
                            self.save();
                        }
                        SettingsAction::RefreshUsage(id) => self.refresh_usage(&id),
                        SettingsAction::RefreshModels(id) => self.refresh_models_for(&id),
                        SettingsAction::ProbeModels(id) => self.probe_models_for(&id),
                        SettingsAction::CheckUpdate => self.check_update(),
                        SettingsAction::ApplyUpdate => self.apply_update(),
                        SettingsAction::PickFolder(audio) => {
                            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                                let path = path.to_string_lossy().to_string();
                                if audio {
                                    self.settings.music_path = path;
                                } else {
                                    self.settings.video_path = path;
                                }
                                self.save();
                                self.reload_library();
                            }
                        }
                    }
                }
            }
        });

        if let Some((message, error, at)) = self.toast.clone() {
            if at.elapsed() < Duration::from_secs(4) {
                let color = if error {
                    common::err_color()
                } else {
                    common::ok_color()
                };
                egui::TopBottomPanel::bottom("toast").show(ctx, |ui| {
                    ui.label(egui::RichText::new(message).color(color));
                });
            } else {
                self.toast = None;
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.settings.volume = self.player.volume();
        self.settings.last_track_path = self.player.current_path().to_string();
        self.settings.recent_plays = self.recent_plays.clone();
        let _ = self.settings.save();
    }
}

fn main() -> eframe::Result<()> {
    let settings = Settings::load();
    let mut options = eframe::NativeOptions::default();
    options.viewport = options.viewport.clone().with_inner_size([1100.0, 720.0]);
    options.viewport = options.viewport.with_min_inner_size([880.0, 600.0]);

    eframe::run_native(
        "YT MP3",
        options,
        Box::new(move |cc| {
            // Register a CJK capable font so Korean text renders correctly.
            fonts::setup(&cc.egui_ctx);

            let app = YtMp3App::new(settings.clone()).map_err(|e| {
                let error: Box<dyn std::error::Error + Send + Sync> =
                    Box::new(std::io::Error::other(e));
                error
            })?;
            Ok(Box::new(app))
        }),
    )
}
