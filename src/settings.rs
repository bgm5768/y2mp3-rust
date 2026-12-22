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
    /// API-key based connection (Gemini, Claude). Empty for OAuth accounts.
    #[serde(default)]
    pub api_key: String,
    /// OAuth client that issued the tokens (e.g. `antigravity`, or the id
    /// ChatGPT issued to this app). Empty for
    /// accounts created before client tracking was added.
    #[serde(default)]
    pub client: String,
    /// Google-side problem with this account (verification needed, free tier
    /// ended, no Code Assist licence). Empty when everything is fine.
    #[serde(default)]
    pub notice: String,
    /// Link Google provides to clear `notice`, when there is one.
    #[serde(default)]
    pub notice_url: String,
    pub usage: ProviderUsage,
}

impl ProviderAccount {
    pub fn is_logged_in(&self) -> bool {
        !self.api_key.is_empty()
            || !self.access_token.is_empty()
            || !self.refresh_token.is_empty()
            || crate::providers::claude_code::is_claude_code(self)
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
    /// Folder open on the player tab when the app closed ("" = all songs).
    pub last_folder: String,
    /// Older versions never stored the play order / repeat choice, so their
    /// saved value is only the old default. False until the app saves them.
    pub playback_modes_saved: bool,
    /// Recently played tracks (oldest first). Auto DJ avoids the last few.
    pub recent_plays: Vec<String>,
    /// Songs marked with ♥.
    pub favorites: Vec<String>,
    /// How many times each song was played.
    pub play_counts: BTreeMap<String, u32>,
    /// Use the keyboard media keys (play/pause, next, previous).
    pub media_keys: bool,
    /// Bright colours instead of the dark theme.
    pub light_theme: bool,
    /// The last messages of the AI chat, so it survives a restart.
    pub chat_history: Vec<crate::ui::ai_tab::ChatMessage>,
    /// Play YouTube songs directly instead of downloading them first.
    pub stream_mode: bool,
    /// Skip ad/sponsor segments inside YouTube songs while streaming.
    pub skip_sponsors: bool,
    pub ytdlp_path: String,
    pub ffmpeg_path: String,
    /// Local AI music backend: "auto", "comfyui" or "ace".
    pub music_backend: String,
    pub comfyui_url: String,
    pub comfyui_model: String,
    pub acemusic_path: String,
    /// Install the standalone ACE Music backend automatically when missing.
    pub music_auto_install: bool,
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
            repeat_mode: "play-through".into(),
            last_track_path: String::new(),
            last_position: 0.0,
            last_folder: String::new(),
            playback_modes_saved: false,
            recent_plays: Vec::new(),
            favorites: Vec::new(),
            play_counts: BTreeMap::new(),
            media_keys: true,
            light_theme: false,
            chat_history: Vec::new(),
            stream_mode: true,
            skip_sponsors: true,
            ytdlp_path: String::new(),
            ffmpeg_path: String::new(),
            music_backend: "auto".into(),
            comfyui_url: "http://127.0.0.1:8188".into(),
            comfyui_model: "ace_music_v1_flash_int8_convrot.safetensors".into(),
            acemusic_path: String::new(),
            music_auto_install: true,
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
        base.join("muser").join("settings.json")
    }

    /// Settings of the old app name (kept so an upgrade keeps accounts and
    /// library paths).
    fn legacy_config_path() -> PathBuf {
        let base = dirs::config_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("y2mp3-rust").join("settings.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let raw = fs::read_to_string(&path)
            .or_else(|_| fs::read_to_string(Self::legacy_config_path()));
        let Ok(raw) = raw else {
            return Self::default();
        };
        let mut settings: Self = serde_json::from_str(&raw).unwrap_or_default();
        settings.migrate();
        settings
    }

    /// Bring older settings files up to date.
    ///
    /// Gemini accounts keep their model when it is a free-tier model;
    /// otherwise it is reset to the default.
    fn migrate(&mut self) {
        for account in self.accounts.iter_mut() {
            if account.kind == "gemini" {
                // Any free-tier model may be picked; anything else (an old
                // pinned or paid model) goes back to the default.
                if !crate::providers::gemini::is_free_tier_model(&account.model) {
                    account.model = crate::providers::gemini::DEFAULT_MODEL.into();
                }
                // Tokens issued to the old Gemini CLI client are rejected by
                // Code Assist. Clear them so the card asks for a fresh
                // Antigravity login instead of failing silently.
                if account.api_key.is_empty()
                    && account.client != "antigravity"
                    && (!account.access_token.is_empty() || !account.refresh_token.is_empty())
                {
                    account.access_token.clear();
                    account.refresh_token.clear();
                    account.expires_at = 0;
                }
                if account.api_key.is_empty() {
                    account.client = "antigravity".into();
                }
            }
        }
        // Versions up to 0.1.5 saved ChatGPT and Claude tokens that this app
        // can no longer use: keep only the kinds of connection it offers now.
        self.accounts.retain(|account| match account.kind.as_str() {
            "codex" => !account.client.is_empty(),
            "claude" => {
                !account.api_key.is_empty()
                    || crate::providers::claude_code::is_claude_code(account)
            }
            kind => kind == "gemini",
        });
        if self.account(&self.default_account_id).is_none() {
            self.default_account_id.clear();
        }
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

#[cfg(test)]
mod tests {
    #[test]
    fn old_codex_and_claude_accounts_are_dropped() {
        let mut settings = super::Settings::default();
        for (id, kind, key, client) in [
            ("g", "gemini", "", ""),
            ("c", "codex", "", ""),
            ("a", "claude", "", ""),
            ("c2", "codex", "", "oaiapp_1"),
            ("a2", "claude", "key", ""),
            ("a3", "claude", "", "claude-code"),
        ] {
            settings.accounts.push(super::ProviderAccount {
                id: id.into(),
                kind: kind.into(),
                name: String::new(),
                account: String::new(),
                access_token: String::new(),
                refresh_token: String::new(),
                expires_at: 0,
                model: String::new(),
                api_key: key.into(),
                client: client.into(),
                notice: String::new(),
                notice_url: String::new(),
                usage: Default::default(),
            });
        }
        settings.default_account_id = "c".into();
        settings.migrate();
        let ids: Vec<_> = settings.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["g", "c2", "a2", "a3"]);
        assert!(settings.default_account_id.is_empty());
    }

    use super::Settings;

    #[test]
    fn old_settings_enable_streaming_by_default() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(settings.stream_mode);
    }

    #[test]
    fn old_settings_skip_sponsor_segments_by_default() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(settings.skip_sponsors);
    }

    #[test]
    fn music_defaults_apply_to_old_settings() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.music_backend, "auto");
        assert_eq!(settings.comfyui_url, "http://127.0.0.1:8188");
        assert_eq!(
            settings.comfyui_model,
            "ace_music_v1_flash_int8_convrot.safetensors"
        );
        assert!(settings.acemusic_path.is_empty());
        assert!(settings.music_auto_install);
    }

    #[test]
    fn download_mode_survives_a_round_trip() {
        let mut settings = Settings::default();
        settings.stream_mode = false;
        let json = serde_json::to_string(&settings).unwrap();
        let loaded: Settings = serde_json::from_str(&json).unwrap();
        assert!(!loaded.stream_mode);
    }
}
