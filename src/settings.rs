//! Persisted application settings.
//!
//! Stored as JSON inside the platform config directory so the app stays
//! portable and does not need a database.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderUsage {
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Free-form provider specific quota info (rate limit headers, quota errors...).
    pub quota: String,
    pub updated_at: u64,
}

impl Default for ProviderUsage {
    fn default() -> Self {
        Self {
            requests: 0,
            input_tokens: 0,
            output_tokens: 0,
            quota: String::new(),
            updated_at: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderAccount {
    /// Stable identifier, e.g. `gemini` or `gemini:2`.
    pub id: String,
    /// Provider kind: `gemini`, `codex`, `claude`.
    pub kind: String,
    /// Label shown in the UI.
    pub name: String,
    /// Signed-in account (email / username) if the provider reports it.
    pub account: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: u64,
    pub model: String,
    pub usage: ProviderUsage,
}

impl ProviderAccount {
    pub fn is_logged_in(&self) -> bool {
        !self.access_token.is_empty() || !self.refresh_token.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub music_path: String,
    pub video_path: String,
    pub quality: String,
    pub format: String,
    pub video_quality: String,
    pub video_format: String,
    pub volume: f32,
    pub order_mode: String,
    pub repeat_mode: String,
    pub last_track_path: String,
    pub last_position: f64,
    pub auto_update_enabled: bool,
    pub last_update_check_at: u64,
    pub applied_update_version: String,
    pub ytdlp_path: String,
    pub ffmpeg_path: String,
    pub accounts: Vec<ProviderAccount>,
    pub default_account_id: String,
    pub ai_limit: u32,
    pub usage: BTreeMap<String, ProviderUsage>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            music_path: default_music_dir(),
            video_path: default_music_dir(),
            quality: "192".into(),
            format: "mp3".into(),
            video_quality: "best".into(),
            video_format: "mp4".into(),
            volume: 0.9,
            order_mode: "normal".into(),
            repeat_mode: "stop-current".into(),
            last_track_path: String::new(),
            last_position: 0.0,
            auto_update_enabled: true,
            last_update_check_at: 0,
            applied_update_version: String::new(),
            ytdlp_path: String::new(),
            ffmpeg_path: String::new(),
            accounts: Vec::new(),
            default_account_id: String::new(),
            ai_limit: 5,
            usage: BTreeMap::new(),
        }
    }
}

fn default_music_dir() -> String {
    dirs::audio_dir()
        .or_else(dirs::home_dir)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

impl Settings {
    pub fn config_path() -> PathBuf {
        let base = dirs::config_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("y2mp3-rust").join("settings.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_json::to_string_pretty(self).unwrap_or_default())
    }

    pub fn audio_root(&self) -> String {
        if self.music_path.is_empty() {
            default_music_dir()
        } else {
            self.music_path.clone()
        }
    }

    pub fn video_root(&self) -> String {
        if self.video_path.is_empty() {
            self.audio_root()
        } else {
            self.video_path.clone()
        }
    }

    pub fn account(&self, id: &str) -> Option<&ProviderAccount> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn account_mut(&mut self, id: &str) -> Option<&mut ProviderAccount> {
        self.accounts.iter_mut().find(|a| a.id == id)
    }

    pub fn default_account(&self) -> Option<&ProviderAccount> {
        if let Some(a) = self.account(&self.default_account_id) {
            return Some(a);
        }
        self.accounts.iter().find(|a| a.is_logged_in())
    }

    pub fn default_account_mut(&mut self) -> Option<&mut ProviderAccount> {
        if self.default_account_id.is_empty() {
            let index = self.accounts.iter().position(|a| a.is_logged_in())?;
            return self.accounts.get_mut(index);
        }
        self.accounts.iter_mut().find(|a| a.id == self.default_account_id)
    }

    pub fn accounts_of_kind(&self, kind: &str) -> Vec<&ProviderAccount> {
        self.accounts
            .iter()
            .filter(|a| a.kind == kind)
            .collect::<Vec<_>>()
    }
}
