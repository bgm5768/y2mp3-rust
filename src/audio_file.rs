//! MP3 / M4A / AAC decoding with symphonia, as a rodio source.
//!
//! rodio's own MP3 decoder can't seek and doesn't know the song length, so
//! the seek bar did nothing and the next song never started on its own.
//! rodio's symphonia wrapper aborts the app on some M4A files (it treats a
//! seek during start-up as impossible). This decoder owns the file, knows
//! its length, seeks to the exact sample and turns every error into a
//! plain message.

use std::path::Path;
use std::time::Duration;

use rodio::source::SeekError;
use rodio::Source;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// Extensions this decoder handles (the rest go to rodio).
pub const EXTENSIONS: [&str; 4] = ["mp3", "m4a", "aac", "mp4"];

pub fn handles(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| EXTENSIONS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

pub struct AudioFile {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    buffer: Vec<i16>,
    offset: usize,
    channels: u16,
    rate: u32,
    total: Option<Duration>,
}

impl AudioFile {
    pub fn open(path: &str) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let options = FormatOptions {
            enable_gapless: true,
            ..Default::default()
        };
        let probed = symphonia::default::get_probe()
            .format(&hint, stream, &options, &MetadataOptions::default())
            .map_err(|e| format!("열 수 없는 파일이에요 ({e})"))?;
        let format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or("재생할 소리가 없는 파일이에요.")?;
        let track_id = track.id;
        let params = track.codec_params.clone();
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| format!("지원하지 않는 형식이에요 ({e})"))?;
        let total = params
            .time_base
            .zip(params.n_frames)
            .map(|(base, frames)| time_to_duration(base.calc_time(frames)))
            .filter(|d| !d.is_zero());

        let mut file = Self {
            format,
            decoder,
            track_id,
            buffer: Vec::new(),
            offset: 0,
            channels: params.channels.map(|c| c.count() as u16).unwrap_or(2),
            rate: params.sample_rate.unwrap_or(44_100),
            total,
        };
        // Decode the first block so channels and sample rate are the real ones.
        if !file.fill() {
            return Err("소리를 읽을 수 없는 파일이에요.".into());
        }
        Ok(file)
    }

    /// Decode the next block into the buffer. False at the end of the song.
    fn fill(&mut self) -> bool {
        let mut errors = 0;
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(_) => return false,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    if decoded.frames() == 0 {
                        continue;
                    }
                    let mut samples = SampleBuffer::<i16>::new(decoded.capacity() as u64, spec);
                    samples.copy_interleaved_ref(decoded);
                    self.channels = spec.channels.count().max(1) as u16;
                    self.rate = spec.rate;
                    self.buffer.clear();
                    self.buffer.extend_from_slice(samples.samples());
                    self.offset = 0;
                    if !self.buffer.is_empty() {
                        return true;
                    }
                }
                // A damaged block: skip it, but give up on a broken file.
                Err(Error::DecodeError(_)) => {
                    errors += 1;
                    if errors > 20 {
                        return false;
                    }
                }
                Err(_) => return false,
            }
        }
    }
}

/// Length of a song from its header only (no decoding). Fast enough to run
/// over a whole library in the background.
pub fn probe_length(path: &str) -> Option<Duration> {
    if handles(path) {
        let file = std::fs::File::open(path).ok()?;
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let probed = symphonia::default::get_probe()
            .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
            .ok()?;
        let track = probed
            .format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)?;
        let params = &track.codec_params;
        return params
            .time_base
            .zip(params.n_frames)
            .map(|(base, frames)| time_to_duration(base.calc_time(frames)))
            .filter(|d| !d.is_zero());
    }
    // wav / flac / ogg: rodio knows the length of these.
    let file = std::fs::File::open(path).ok()?;
    let decoder = rodio::Decoder::new(std::io::BufReader::new(file)).ok()?;
    decoder.total_duration().filter(|d| !d.is_zero())
}

/// The cover picture stored inside a song file (MP3 ID3 tag, M4A cover),
/// as the raw image bytes.
pub fn cover_art(path: &str) -> Option<Vec<u8>> {
    if !handles(path) {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut probed = symphonia::default::get_probe()
        .format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default())
        .ok()?;
    // Tags read before the audio (ID3v2) live on the probe result, tags inside
    // the container (MP4) on the reader.
    let mut found = None;
    if let Some(meta) = probed.metadata.get() {
        if let Some(rev) = meta.current() {
            found = pick_cover(rev.visuals());
        }
    }
    if found.is_none() {
        if let Some(rev) = probed.format.metadata().current() {
            found = pick_cover(rev.visuals());
        }
    }
    found
}

fn pick_cover(visuals: &[symphonia::core::meta::Visual]) -> Option<Vec<u8>> {
    use symphonia::core::meta::StandardVisualKey;
    visuals
        .iter()
        .find(|v| v.usage == Some(StandardVisualKey::FrontCover))
        .or_else(|| visuals.first())
        .map(|v| v.data.to_vec())
        .filter(|d| !d.is_empty())
}

fn time_to_duration(time: Time) -> Duration {
    Duration::from_secs(time.seconds) + Duration::from_secs_f64(time.frac.clamp(0.0, 0.999_999))
}

impl Iterator for AudioFile {
    type Item = i16;

    fn next(&mut self) -> Option<i16> {
        if self.offset >= self.buffer.len() && !self.fill() {
            return None;
        }
        let sample = self.buffer[self.offset];
        self.offset += 1;
        Some(sample)
    }
}

impl Source for AudioFile {
    fn current_frame_len(&self) -> Option<usize> {
        Some(self.buffer.len().saturating_sub(self.offset).max(1))
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let mut target = pos.as_secs_f64();
        if let Some(total) = self.total {
            target = target.min((total.as_secs_f64() - 0.05).max(0.0));
        }
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::from(target),
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| SeekError::Other(Box::new(std::io::Error::other(e.to_string()))))?;
        self.decoder.reset();
        self.buffer.clear();
        self.offset = 0;
        // The reader lands on a block boundary: skip to the exact sample.
        let mut skip = seeked.required_ts.saturating_sub(seeked.actual_ts);
        while self.fill() {
            let channels = self.channels.max(1) as usize;
            let frames = (self.buffer.len() / channels) as u64;
            if frames > skip {
                self.offset = skip as usize * channels;
                break;
            }
            skip -= frames;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
    }

    fn seconds_left(file: &mut AudioFile) -> f64 {
        let (channels, rate) = (file.channels() as f64, file.sample_rate() as f64);
        file.by_ref().count() as f64 / channels / rate
    }

    #[test]
    fn songs_know_their_length_and_seek() {
        for name in ["tone.mp3", "tone.m4a"] {
            let path = fixture(name);
            assert!(handles(&path));
            let mut file = AudioFile::open(&path).unwrap();
            let total = file.total_duration().unwrap().as_secs_f64();
            assert!((total - 2.0).abs() < 0.1, "{name}: {total}");
            file.try_seek(Duration::from_millis(1500)).unwrap();
            let left = seconds_left(&mut file);
            assert!((left - (total - 1.5)).abs() < 0.05, "{name}: {left}");
        }
    }

    #[test]
    fn covers_inside_song_files_are_found() {
        let mp3 = cover_art(&fixture("cover.mp3")).expect("mp3 cover");
        assert!(image::load_from_memory(&mp3).is_ok());
        let m4a = cover_art(&fixture("cover.m4a")).expect("m4a cover");
        assert!(image::load_from_memory(&m4a).is_ok());
        // A song without a picture has none.
        assert!(cover_art(&fixture("tone.mp3")).is_none());
        // Lengths come from the header.
        let length = probe_length(&fixture("tone.m4a")).unwrap().as_secs_f64();
        assert!((length - 2.0).abs() < 0.1, "{length}");
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_crash() {
        let path = std::env::temp_dir().join(format!("muser-broken-{}.m4a", std::process::id()));
        std::fs::write(&path, b"not really a song").unwrap();
        assert!(AudioFile::open(&path.to_string_lossy()).is_err());
        std::fs::remove_file(&path).unwrap();
    }
}
