//! Audio playback backed by rodio.
//!
//! Local files are decoded directly. YouTube songs are streamed: `yt-dlp`
//! resolves the audio URL and `ffmpeg` decodes it to raw PCM, which rodio
//! plays through a small bounded channel. Nothing is written to disk, and
//! the YouTube web player (with its ads) is never involved.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rodio::{Decoder, OutputStream, Sink, Source};

/// Handle to the background ffmpeg/yt-dlp process of a stream.
struct StreamHandle {
    cancel: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

/// A live PCM stream produced by ffmpeg.
struct StreamSource {
    rx: Receiver<Vec<f32>>,
    buffer: Vec<f32>,
    position: usize,
    channels: u16,
    sample_rate: u32,
    duration_ms: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
}

impl Iterator for StreamSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if self.position < self.buffer.len() {
                let sample = self.buffer[self.position];
                self.position += 1;
                return Some(sample);
            }
            if self.cancel.load(Ordering::Relaxed) {
                return None;
            }
            // Never block the audio thread forever: checking `cancel` lets
            // stop()/track changes end the stream promptly.
            match self
                .rx
                .recv_timeout(std::time::Duration::from_millis(200))
            {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        return None;
                    }
                    self.buffer = chunk;
                    self.position = 0;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // Keep the audio callback responsive while yt-dlp/ffmpeg
                    // are still buffering: output silence instead of blocking.
                    return Some(0.0);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

impl Source for StreamSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        let ms = self.duration_ms.load(Ordering::Relaxed);
        if ms > 0 {
            Some(Duration::from_millis(ms))
        } else {
            None
        }
    }
}

pub struct Player {
    _stream: OutputStream,
    sink: Sink,
    current_path: String,
    /// YouTube title for a streamed track (empty for local files).
    stream_title: String,
    stream: Option<StreamHandle>,
    /// Skip ad/sponsor segments inside the YouTube audio (SponsorBlock).
    skip_sponsors: bool,
    /// How many ad segments the current stream skips.
    stream_skipped_ads: Arc<AtomicUsize>,
    /// Duration reported by yt-dlp, shared with the stream source.
    stream_duration_ms: Arc<AtomicU64>,
    /// Last stream error (shown by the app if it is not empty).
    stream_error: Arc<Mutex<String>>,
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
    /// Where a song loaded with `load_paused` should start once played.
    pending_seek: Option<Duration>,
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
            stream_title: String::new(),
            stream: None,
            skip_sponsors: true,
            stream_skipped_ads: Arc::new(AtomicUsize::new(0)),
            stream_duration_ms: Arc::new(AtomicU64::new(0)),
            stream_error: Arc::new(Mutex::new(String::new())),
            duration: Duration::ZERO,
            position: Duration::ZERO,
            playing: false,
            volume: 0.9,
            order_mode: OrderMode::Normal,
            repeat_mode: RepeatMode::PlayThrough,
            last_pos: Duration::ZERO,
            last_progress: std::time::Instant::now(),
            finished: false,
            pending_seek: None,
        })
    }

    pub fn play_file(&mut self, path: &str) -> Result<(), String> {
        let (decoder, duration) = open_source(path)?;
        self.stop_stream();
        self.duration = duration;
        self.sink.stop();
        self.sink.append(decoder);
        self.sink.set_volume(self.volume);
        self.sink.play();
        self.current_path = path.to_string();
        self.stream_title.clear();
        self.stream_skipped_ads.store(0, Ordering::Relaxed);
        self.position = Duration::ZERO;
        self.playing = true;
        self.finished = false;
        self.last_pos = Duration::ZERO;
        self.last_progress = std::time::Instant::now();
        self.pending_seek = None;
        Ok(())
    }

    /// Play a YouTube song directly from the stream — no file is saved and
    /// no YouTube ad is played.
    pub fn play_stream(&mut self, url: &str, title: &str) -> Result<(), String> {
        let ytdlp = crate::converter::ytdlp_path("").ok_or_else(|| {
            "yt-dlp 를 찾을 수 없습니다. 설정에서 설치해주세요.".to_string()
        })?;
        let ffmpeg = crate::converter::ffmpeg_path("").ok_or_else(|| {
            "ffmpeg 를 찾을 수 없습니다. 설정에서 설치해주세요.".to_string()
        })?;

        self.stop_stream();
        self.stream_duration_ms.store(0, Ordering::Relaxed);
        self.stream_skipped_ads.store(0, Ordering::Relaxed);
        if let Ok(mut error) = self.stream_error.lock() {
            error.clear();
        }

        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(8);
        let cancel = Arc::new(AtomicBool::new(false));
        let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let duration_ms = self.stream_duration_ms.clone();
        let skipped_ads = self.stream_skipped_ads.clone();
        let error = self.stream_error.clone();
        let skip_sponsors = self.skip_sponsors;

        let page_url = url.to_string();
        let thread_cancel = cancel.clone();
        let thread_child = child.clone();
        std::thread::spawn(move || {
            // SponsorBlock is fetched while yt-dlp resolves the stream, so the
            // lookup does not add to the startup wait.
            let sponsor_lookup = if skip_sponsors {
                let video_id = crate::video_id(&page_url);
                if video_id.is_empty() {
                    None
                } else {
                    Some(std::thread::spawn(move || {
                        crate::sponsor::fetch_segments(&video_id)
                    }))
                }
            } else {
                None
            };

            let direct = resolve_stream_url(&ytdlp, &page_url, &duration_ms, &thread_cancel);
            if thread_cancel.load(Ordering::Relaxed) {
                return;
            }
            let Some(stream_url) = direct else {
                if let Ok(mut message) = error.lock() {
                    *message =
                        "YouTube 스트림 주소를 가져오지 못했습니다. yt-dlp를 업데이트해주세요."
                            .into();
                }
                return;
            };

            // Community-marked ad/sponsor ranges are dropped by ffmpeg while
            // it decodes, so the stream jumps straight to the next song part.
            let mut ad_segments = Vec::new();
            if let Some(handle) = sponsor_lookup {
                let raw = handle.join().unwrap_or_default();
                let duration_secs = duration_ms.load(Ordering::Relaxed) as f64 / 1000.0;
                ad_segments = crate::sponsor::sanitize(raw, duration_secs);
                if !ad_segments.is_empty() {
                    skipped_ads.store(ad_segments.len(), Ordering::Relaxed);
                    let skipped = crate::sponsor::skipped_seconds(&ad_segments);
                    let original = duration_ms.load(Ordering::Relaxed);
                    if original > 0 {
                        let remaining = (original as f64 - skipped * 1000.0).max(0.0) as u64;
                        duration_ms.store(remaining, Ordering::Relaxed);
                    }
                }
            }
            let ad_filter = crate::sponsor::filter_expression(&ad_segments);

            let mut command = Command::new(&ffmpeg);
            command.args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-reconnect",
                "1",
                "-reconnect_streamed",
                "1",
                "-reconnect_delay_max",
                "5",
                "-i",
                &stream_url,
            ]);
            if !ad_filter.is_empty() {
                command.arg("-af").arg(&ad_filter);
            }
            command.args([
                "-vn",
                "-f",
                "f32le",
                "-acodec",
                "pcm_f32le",
                "-ac",
                "2",
                "-ar",
                "48000",
                "pipe:1",
            ]);
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            hide_console(&mut command);
            let Ok(mut process) = command.spawn() else {
                skipped_ads.store(0, Ordering::Relaxed);
                if let Ok(mut message) = error.lock() {
                    *message = "YouTube 스트림을 시작할 수 없습니다 (ffmpeg).".into();
                }
                return;
            };
            let Some(mut stdout) = process.stdout.take() else {
                let _ = process.kill();
                return;
            };
            if let Ok(mut slot) = thread_child.lock() {
                *slot = Some(process);
            }

            // ffmpeg emits interleaved little-endian f32 samples. Reads can
            // split a sample, so keep the tail until the next chunk.
            let mut pending: Vec<u8> = Vec::new();
            let mut buffer = vec![0u8; 64 * 1024];
            let mut sent_any = false;
            loop {
                if thread_cancel.load(Ordering::Relaxed) {
                    break;
                }
                match stdout.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        pending.extend_from_slice(&buffer[..read]);
                        let usable = pending.len() / 4 * 4;
                        if usable > 0 {
                            let samples: Vec<f32> = pending[..usable]
                                .chunks_exact(4)
                                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                                .collect();
                            pending.drain(..usable);
                            if tx.send(samples).is_err() {
                                break;
                            }
                            sent_any = true;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }

            if !sent_any && !thread_cancel.load(Ordering::Relaxed) {
                if let Ok(mut message) = error.lock() {
                    *message = "YouTube 스트림을 열 수 없습니다. 잠시 후 다시 시도해주세요."
                        .into();
                }
            }

            // The process is done (or cancelled): release it.
            if let Ok(mut slot) = thread_child.lock() {
                if let Some(mut process) = slot.take() {
                    let _ = process.kill();
                    let _ = process.wait();
                }
            }
        });

        let source = StreamSource {
            rx,
            buffer: Vec::new(),
            position: 0,
            channels: 2,
            sample_rate: 48_000,
            duration_ms: self.stream_duration_ms.clone(),
            cancel: cancel.clone(),
        };
        self.sink.stop();
        self.sink.append(source);
        self.sink.set_volume(self.volume);
        self.sink.play();
        self.current_path = url.to_string();
        self.stream_title = title.to_string();
        self.stream = Some(StreamHandle { cancel, child });
        self.duration = Duration::ZERO;
        self.position = Duration::ZERO;
        self.playing = true;
        self.finished = false;
        self.last_pos = Duration::ZERO;
        self.last_progress = std::time::Instant::now();
        Ok(())
    }

    /// True when the current track is a YouTube stream (not a local file).
    pub fn is_stream(&self) -> bool {
        self.current_path.starts_with("http")
    }

    /// Turn SponsorBlock ad/sponsor skipping on or off.
    pub fn set_skip_sponsors(&mut self, enabled: bool) {
        self.skip_sponsors = enabled;
    }

    /// Ad/sponsor segments the current stream skips.
    pub fn skipped_ads(&self) -> usize {
        self.stream_skipped_ads.load(Ordering::Relaxed)
    }

    /// Title to show in the player/chat for the current track.
    pub fn display_title(&self) -> String {
        if !self.stream_title.is_empty() {
            return self.stream_title.clone();
        }
        if self.current_path.is_empty() {
            return String::new();
        }
        self.current_path
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&self.current_path)
            .to_string()
    }

    /// An error from the streaming pipeline, if one occurred.
    pub fn take_stream_error(&mut self) -> Option<String> {
        let mut error = self.stream_error.lock().ok()?;
        if error.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut *error))
        }
    }

    fn stop_stream(&mut self) {
        if let Some(handle) = self.stream.take() {
            handle.cancel.store(true, Ordering::Relaxed);
            if let Ok(mut slot) = handle.child.lock() {
                if let Some(mut child) = slot.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }

    pub fn play(&mut self) {
        if let Some(position) = self.pending_seek.take() {
            self.seek(position);
            return;
        }
        // The song already ended (or was stopped): start it again.
        if self.sink.empty() && !self.current_path.is_empty() && !self.is_stream() {
            let path = self.current_path.clone();
            let _ = self.play_file(&path);
            return;
        }
        self.sink.play();
        self.playing = true;
    }

    pub fn toggle(&mut self) {
        if self.playing {
            self.sink.pause();
            self.playing = false;
        } else {
            self.play();
        }
    }

    pub fn pause(&mut self) {
        self.sink.pause();
        self.playing = false;
    }

    pub fn stop(&mut self) {
        self.stop_stream();
        self.sink.stop();
        self.playing = false;
        self.position = Duration::ZERO;
    }

    pub fn seek(&mut self, position: Duration) {
        if self.current_path.is_empty() || self.is_stream() {
            // Live streams have no random access.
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

    /// Load a local song without starting it (used to restore the last song
    /// when the app starts).
    pub fn load_paused(&mut self, path: &str, position: Duration) -> Result<(), String> {
        let (decoder, duration) = open_source(path)?;
        self.stop_stream();
        self.duration = duration;
        // Paused before anything is queued, so not a sample is heard.
        self.sink.stop();
        self.sink.pause();
        self.sink.append(decoder);
        self.sink.set_volume(self.volume);
        self.current_path = path.to_string();
        self.stream_title.clear();
        self.playing = false;
        self.finished = false;
        let resume = position > Duration::from_secs(1) && position < self.duration;
        self.position = if resume { position } else { Duration::ZERO };
        self.pending_seek = resume.then_some(position);
        Ok(())
    }

    /// Move the playing position by `delta_secs` (negative = back).
    pub fn seek_by(&mut self, delta_secs: f32) {
        if self.current_path.is_empty() || self.is_stream() {
            return;
        }
        let was_playing = self.playing;
        let target = (self.position.as_secs_f32() + delta_secs).max(0.0);
        let target = if self.duration > Duration::ZERO {
            target.min((self.duration.as_secs_f32() - 0.5).max(0.0))
        } else {
            target
        };
        self.seek(Duration::from_secs_f32(target));
        if !was_playing {
            self.pause();
        }
    }

    /// Close the local file that is playing so it can be moved.
    /// Returns what is needed to pick the song up again.
    pub fn release_file(&mut self) -> Option<(String, Duration, bool)> {
        if self.current_path.is_empty() || self.is_stream() {
            return None;
        }
        let saved = (self.current_path.clone(), self.position, self.playing);
        self.sink.stop();
        Some(saved)
    }

    /// Continue a song released with [`Player::release_file`], at its new path.
    pub fn resume_file(&mut self, path: &str, position: Duration, playing: bool) {
        if self.play_file(path).is_err() {
            self.current_path = path.to_string();
            self.playing = false;
            return;
        }
        if position > Duration::ZERO {
            self.seek(position);
        }
        if !playing {
            self.pause();
        }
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
        if self.is_stream() {
            // yt-dlp reports the real duration a moment after playback starts.
            let ms = self.stream_duration_ms.load(Ordering::Relaxed);
            if ms > 0 {
                self.duration = Duration::from_millis(ms);
            }
        }
        let elapsed = self.sink.get_pos();
        self.position = elapsed;
        if self.sink.empty() {
            if self.duration > Duration::ZERO {
                self.position = self.duration;
                self.finished = true;
                return;
            }
            // A stream with an unknown duration: it ended once some audio
            // had actually been played.
            if self.is_stream() && elapsed > Duration::from_millis(500) {
                self.finished = true;
                return;
            }
            // A local file whose length could not be read.
            if !self.is_stream() && !self.current_path.is_empty() {
                self.finished = true;
                return;
            }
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
        if self.is_stream() {
            let url = self.current_path.clone();
            let title = self.stream_title.clone();
            let _ = self.play_stream(&url, &title);
        } else if !self.current_path.is_empty() {
            let path = self.current_path.clone();
            let _ = self.play_file(&path);
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop_stream();
    }
}

/// Ask yt-dlp for the direct audio URL and the duration of a video.
fn resolve_stream_url(
    ytdlp: &Path,
    page_url: &str,
    duration_ms: &AtomicU64,
    cancel: &AtomicBool,
) -> Option<String> {
    let mut command = Command::new(ytdlp);
    command.args([
        "--no-playlist",
        "--no-warnings",
        "-f",
        "bestaudio/best",
        "-g",
        "--print",
        "duration",
        page_url,
    ]);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_console(&mut command);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut url = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("http") {
            url = Some(line.to_string());
        } else if let Ok(seconds) = line.parse::<f64>() {
            if seconds > 0.0 {
                duration_ms.store((seconds * 1000.0) as u64, Ordering::Relaxed);
            }
        }
    }
    url
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW: no console flashes while yt-dlp/ffmpeg run.
    command.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

pub fn format_time(duration: Duration) -> String {
    let total = duration.as_secs();
    format!("{}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_source_yields_the_queued_pcm() {
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        tx.send(vec![0.1, 0.2, 0.3, 0.4]).unwrap();
        drop(tx);
        let source = StreamSource {
            rx,
            buffer: Vec::new(),
            position: 0,
            channels: 2,
            sample_rate: 48_000,
            duration_ms: Arc::new(AtomicU64::new(1_000)),
            cancel: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(source.channels(), 2);
        assert_eq!(source.sample_rate(), 48_000);
        assert_eq!(source.total_duration(), Some(Duration::from_secs(1)));
        let samples: Vec<f32> = source.collect();
        assert_eq!(samples, vec![0.1, 0.2, 0.3, 0.4]);
    }
}


/// Open a local song for playing, with its length (zero when unknown).
fn open_source(path: &str) -> Result<(Box<dyn Source<Item = i16> + Send>, Duration), String> {
    if crate::audio_file::handles(path) {
        match crate::audio_file::AudioFile::open(path) {
            Ok(file) => {
                let duration = file.total_duration().unwrap_or(Duration::ZERO);
                return Ok((Box::new(file), duration));
            }
            // An odd MP3 can still play with rodio's decoder (no seeking).
            Err(_) if path.to_lowercase().ends_with(".mp3") => {}
            Err(e) => return Err(e),
        }
    }
    let file = std::fs::File::open(Path::new(path)).map_err(|e| e.to_string())?;
    let decoder = Decoder::new(std::io::BufReader::new(file)).map_err(|e| {
        let ext = Path::new(path)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if ext == "opus" {
            "opus 파일은 아직 재생할 수 없어요. mp3나 m4a로 받아 주세요.".to_string()
        } else {
            e.to_string()
        }
    })?;
    let duration = decoder.total_duration().unwrap_or(Duration::ZERO);
    Ok((Box::new(decoder), duration))
}
