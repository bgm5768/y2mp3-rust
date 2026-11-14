//! Audio playback backed by rodio.

use std::path::Path;
use std::time::Duration;

use rodio::{Decoder, OutputStream, Sink, Source};

pub struct Player {
    _stream: OutputStream,
    sink: Sink,
    current_path: String,
    duration: Duration,
    position: Duration,
    playing: bool,
    volume: f32,
    order_mode: OrderMode,
    repeat_mode: RepeatMode,
    /// Last position the audio device reported.
    last_pos: Duration,
    /// When the position last moved (used to detect a dead audio device).
    last_progress: std::time::Instant,
    /// Set when the current track ended.
    finished: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderMode {
    Normal,
    Shuffle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatMode {
    StopCurrent,
    RepeatOne,
    PlayThrough,
    RepeatQueue,
}

impl Player {
    pub fn new() -> Result<Self, String> {
        let (_stream, handle) = rodio::OutputStream::try_default()
            .map_err(|e| format!("오디오 출력 초기화 실패: {e}"))?;
        let sink = Sink::try_new(&handle).map_err(|e| format!("오디오 출력 초기화 실패: {e}"))?;
        Ok(Self {
            _stream,
            sink,
            current_path: String::new(),
            duration: Duration::ZERO,
            position: Duration::ZERO,
            playing: false,
            volume: 0.9,
            order_mode: OrderMode::Normal,
            repeat_mode: RepeatMode::StopCurrent,
            last_pos: Duration::ZERO,
            last_progress: std::time::Instant::now(),
            finished: false,
        })
    }

    pub fn play_file(&mut self, path: &str) -> Result<(), String> {
        let file = std::fs::File::open(Path::new(path)).map_err(|e| e.to_string())?;
        let decoder = Decoder::new(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
        self.duration = decoder.total_duration().unwrap_or(Duration::ZERO);
        self.sink.stop();
        self.sink.append(decoder);
        self.sink.set_volume(self.volume);
        self.sink.play();
        self.current_path = path.to_string();
        self.position = Duration::ZERO;
        self.playing = true;
        self.finished = false;
        self.last_pos = Duration::ZERO;
        self.last_progress = std::time::Instant::now();
        Ok(())
    }

    pub fn play(&mut self) {
        self.sink.play();
        self.playing = true;
    }

    pub fn toggle(&mut self) {
        if self.playing {
            self.sink.pause();
            self.playing = false;
        } else {
            self.sink.play();
            self.playing = true;
        }
    }

    pub fn pause(&mut self) {
        self.sink.pause();
        self.playing = false;
    }

    pub fn stop(&mut self) {
        self.sink.stop();
        self.playing = false;
        self.position = Duration::ZERO;
    }

    pub fn seek(&mut self, position: Duration) {
        if self.current_path.is_empty() {
            return;
        }
        let path = self.current_path.clone();
        if let Err(e) = self.play_file(&path) {
            eprintln!("seek failed: {e}");
            return;
        }
        self.position = position;
        if self.position < self.duration {
            // `try_seek` takes the position from the beginning of the track.
            // Seeking by the *remaining* time jumped to the end, which made
            // the song stop right away (no sound at all).
            if let Err(e) = self.sink.try_seek(position) {
                eprintln!("seek failed: {e}");
            }
        }
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        self.sink.set_volume(self.volume);
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn is_playing(&self) -> bool {
        self.playing && !self.sink.empty()
    }

    pub fn current_path(&self) -> &str {
        &self.current_path
    }

    pub fn position(&self) -> Duration {
        self.position
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn order_mode(&self) -> OrderMode {
        self.order_mode
    }

    pub fn set_order_mode(&mut self, mode: OrderMode) {
        self.order_mode = mode;
    }

    pub fn repeat_mode(&self) -> RepeatMode {
        self.repeat_mode
    }

    pub fn set_repeat_mode(&mut self, mode: RepeatMode) {
        self.repeat_mode = mode;
    }

    /// Returns true once when the current track has finished.
    pub fn take_finished(&mut self) -> bool {
        if self.finished {
            self.finished = false;
            return true;
        }
        false
    }

    /// Called every frame to keep the position in sync.
    pub fn tick(&mut self) {
        if !self.playing {
            return;
        }
        let elapsed = self.sink.get_pos();
        self.position = elapsed;
        if self.sink.empty() && self.duration > Duration::ZERO {
            self.position = self.duration;
            self.finished = true;
            return;
        }

        // The audio device can die (headset unplugged, output switched) and
        // then the position never moves again. Recover by opening a new
        // output and starting the track again.
        if elapsed > self.last_pos {
            self.last_pos = elapsed;
            self.last_progress = std::time::Instant::now();
        } else if self.duration > Duration::ZERO
            && self.last_progress.elapsed() > Duration::from_secs(3)
        {
            self.last_progress = std::time::Instant::now();
            self.last_pos = Duration::ZERO;
            self.recover_audio();
        }
    }

    /// Re-open the audio output and play the current track again.
    fn recover_audio(&mut self) {
        let Ok((stream, handle)) = rodio::OutputStream::try_default() else {
            return;
        };
        let Ok(sink) = Sink::try_new(&handle) else {
            return;
        };
        self._stream = stream;
        self.sink = sink;
        self.sink.set_volume(self.volume);
        if !self.current_path.is_empty() {
            let path = self.current_path.clone();
            let _ = self.play_file(&path);
        }
    }
}

pub fn format_time(duration: Duration) -> String {
    let total = duration.as_secs();
    format!("{}:{:02}", total / 60, total % 60)
}
