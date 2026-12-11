//! Song lengths for the song list ("3:42") and the folder total.
//!
//! Reading the length of every song takes a moment on a big library, so it
//! runs on a background thread and the answers are kept in a small file next
//! to the settings. A song is read again only when its file changed.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

use serde::{Deserialize, Serialize};

use crate::library::Track;

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    /// path -> (file modified time, seconds)
    songs: HashMap<String, (u64, f64)>,
}

pub struct SongLengths {
    stored: Stored,
    /// Lengths by path, for the list.
    pub seconds: HashMap<String, f64>,
    pending: HashSet<String>,
    tx: Sender<(String, u64, Option<f64>)>,
    rx: Receiver<(String, u64, Option<f64>)>,
    dirty: bool,
}

fn cache_path() -> PathBuf {
    crate::settings::Settings::config_path()
        .parent()
        .map(|p| p.join("song-lengths.json"))
        .unwrap_or_else(|| PathBuf::from("song-lengths.json"))
}

impl SongLengths {
    pub fn load() -> Self {
        let stored: Stored = std::fs::read_to_string(cache_path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let (tx, rx) = channel();
        Self {
            stored,
            seconds: HashMap::new(),
            pending: HashSet::new(),
            tx,
            rx,
            dirty: false,
        }
    }

    /// Look up every song; read the ones not known yet in the background.
    pub fn request(&mut self, tracks: &[Track]) {
        self.seconds.clear();
        let mut missing = Vec::new();
        for track in tracks {
            match self.stored.songs.get(&track.path) {
                Some((mtime, secs)) if *mtime == track.modified_at => {
                    if *secs > 0.0 {
                        self.seconds.insert(track.path.clone(), *secs);
                    }
                }
                _ => {
                    if self.pending.insert(track.path.clone()) {
                        missing.push((track.path.clone(), track.modified_at));
                    }
                }
            }
        }
        if missing.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            for (path, mtime) in missing {
                let secs = crate::audio_file::probe_length(&path).map(|d| d.as_secs_f64());
                if tx.send((path, mtime, secs)).is_err() {
                    return;
                }
            }
        });
    }

    /// Take in finished reads: the songs whose length is now known.
    pub fn poll(&mut self) -> Vec<(String, f64)> {
        let mut found = Vec::new();
        while let Ok((path, mtime, secs)) = self.rx.try_recv() {
            self.pending.remove(&path);
            // 0 = could not be read; remembered so it isn't tried every start.
            let value = secs.unwrap_or(0.0);
            self.stored.songs.insert(path.clone(), (mtime, value));
            if value > 0.0 {
                self.seconds.insert(path.clone(), value);
                found.push((path, value));
            }
            self.dirty = true;
        }
        found
    }

    /// Write the file when there is something new (forgets deleted songs).
    pub fn save(&mut self, tracks: &[Track]) {
        if !self.dirty || !self.pending.is_empty() {
            return;
        }
        let known: HashSet<&str> = tracks.iter().map(|t| t.path.as_str()).collect();
        self.stored.songs.retain(|path, _| known.contains(path.as_str()));
        if let Ok(text) = serde_json::to_string(&self.stored) {
            let path = cache_path();
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(path, text);
        }
        self.dirty = false;
    }
}

/// "1시간 12분" / "48분" / "2분" for a folder total.
pub fn total_label(seconds: f64) -> String {
    let minutes = (seconds / 60.0).round() as u64;
    if minutes >= 60 {
        let (h, m) = (minutes / 60, minutes % 60);
        if m == 0 {
            format!("{h}시간")
        } else {
            format!("{h}시간 {m}분")
        }
    } else {
        format!("{}분", minutes.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_totals_read_naturally() {
        assert_eq!(total_label(20.0), "1분");
        assert_eq!(total_label(48.0 * 60.0), "48분");
        assert_eq!(total_label(3600.0), "1시간");
        assert_eq!(total_label(72.0 * 60.0 + 10.0), "1시간 12분");
    }

    #[test]
    fn lengths_are_read_in_the_background() {
        let fixture = format!("{}/tests/fixtures/tone.mp3", env!("CARGO_MANIFEST_DIR"));
        let track = Track {
            path: fixture.clone(),
            modified_at: 7,
            ..Default::default()
        };
        let (tx, rx) = channel();
        let mut lengths = SongLengths {
            stored: Stored::default(),
            seconds: HashMap::new(),
            pending: HashSet::new(),
            tx,
            rx,
            dirty: false,
        };
        lengths.request(std::slice::from_ref(&track));
        let started = std::time::Instant::now();
        while !lengths.seconds.contains_key(&fixture) {
            lengths.poll();
            assert!(started.elapsed().as_secs() < 10, "no length came back");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!((lengths.seconds[&fixture] - 2.0).abs() < 0.1);
        // Known now: asking again starts no new read.
        lengths.request(std::slice::from_ref(&track));
        assert!(lengths.pending.is_empty());
        assert!(lengths.seconds.contains_key(&fixture));
    }
}
