//! SponsorBlock lookups for ad/sponsor segments inside a YouTube song.
//!
//! YouTube's own ads never reach this app: playback uses the direct audio
//! stream (`yt-dlp` + `ffmpeg`), not the web player. Some uploads still have
//! an ad read, a promo intro or an outro baked into the audio; SponsorBlock
//! users mark those ranges, and an ffmpeg `aselect` filter drops them while
//! streaming — no file is written and playback keeps going.

use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Community categories that are normally skipped.
const SKIPPED_CATEGORIES: [&str; 8] = [
    "sponsor",
    "selfpromo",
    "interaction",
    "intro",
    "outro",
    "preview",
    "music_offtopic",
    "filler",
];

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "videoID")]
    video_id: String,
    segments: Vec<RawSegment>,
}

#[derive(Deserialize)]
struct RawSegment {
    category: String,
    #[serde(rename = "actionType")]
    action_type: String,
    /// `[start, end]` in seconds.
    segment: Vec<f64>,
}

/// Ask SponsorBlock for the ad/sponsor ranges of a video.
///
/// Only a 4-character SHA-256 hash prefix of the video id is sent (the API's
/// privacy design); the exact video is picked out of the answer locally.
/// Any failure returns an empty list: playback must never wait on this.
pub fn fetch_segments(video_id: &str) -> Vec<(f64, f64)> {
    if video_id.is_empty() {
        return Vec::new();
    }
    let digest = Sha256::digest(video_id.as_bytes());
    let prefix: String = digest.iter().take(2).map(|b| format!("{b:02x}")).collect();
    let url = format!("https://sponsor.ajay.app/api/skipSegments/{prefix}");
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(2))
        .user_agent(concat!(
            "muser/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/bgm5768/y2mp3-rust-releases)"
        ))
        .build()
    else {
        return Vec::new();
    };
    let Ok(response) = client.get(url).send() else {
        return Vec::new();
    };
    if !response.status().is_success() {
        return Vec::new();
    }
    let Ok(entries) = response.json::<Vec<Entry>>() else {
        return Vec::new();
    };
    ranges_for(&entries, video_id)
}

/// Pick this video's skippable ranges out of a SponsorBlock answer.
fn ranges_for(entries: &[Entry], video_id: &str) -> Vec<(f64, f64)> {
    let mut ranges = Vec::new();
    for entry in entries {
        if entry.video_id != video_id {
            continue;
        }
        for segment in &entry.segments {
            if segment.action_type != "skip" {
                continue;
            }
            if !SKIPPED_CATEGORIES.contains(&segment.category.as_str()) {
                continue;
            }
            let Some(start) = segment.segment.first().copied() else {
                continue;
            };
            let Some(end) = segment.segment.get(1).copied() else {
                continue;
            };
            if start.is_finite() && end.is_finite() && end > start && start >= 0.0 {
                ranges.push((start, end));
            }
        }
    }
    ranges
}

/// Merge overlapping ranges and drop data that would eat the whole song.
pub fn sanitize(mut ranges: Vec<(f64, f64)>, duration: f64) -> Vec<(f64, f64)> {
    // A range can run past the end of a short upload; clamp it so the
    // duration we report stays in sync with what ffmpeg actually removes.
    if duration > 0.0 {
        ranges.retain_mut(|(start, end)| {
            *end = end.min(duration);
            *end > *start
        });
    }
    ranges.retain(|(start, end)| end > start);
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut() {
            // Segments that touch (or overlap) become one range.
            if start <= last.1 + 0.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    if duration > 0.0 {
        let skipped: f64 = merged.iter().map(|(start, end)| end - start).sum();
        // Bad community data must not silence the song.
        if skipped > duration * 0.7 {
            return Vec::new();
        }
    }
    merged
}

/// Total seconds removed from the stream.
pub fn skipped_seconds(ranges: &[(f64, f64)]) -> f64 {
    ranges.iter().map(|(start, end)| end - start).sum()
}

/// ffmpeg audio filter that drops the given ranges.
pub fn filter_expression(ranges: &[(f64, f64)]) -> String {
    if ranges.is_empty() {
        return String::new();
    }
    let expression = ranges
        .iter()
        .map(|(start, end)| format!("between(t,{start:.3},{end:.3})"))
        .collect::<Vec<_>>()
        .join("+");
    format!("aselect='not({expression})'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_segments_are_merged() {
        let ranges = sanitize(vec![(10.0, 20.0), (15.0, 25.0), (30.0, 31.0)], 100.0);
        assert_eq!(ranges, vec![(10.0, 25.0), (30.0, 31.0)]);
    }

    #[test]
    fn full_length_bad_data_is_ignored() {
        assert!(sanitize(vec![(0.0, 90.0)], 100.0).is_empty());
    }

    #[test]
    fn ranges_past_the_end_are_clamped() {
        assert_eq!(sanitize(vec![(90.0, 120.0)], 100.0), vec![(90.0, 100.0)]);
    }

    #[test]
    fn filter_drops_each_range() {
        let filter = filter_expression(&[(3.0, 6.5), (10.0, 12.0)]);
        assert_eq!(
            filter,
            "aselect='not(between(t,3.000,6.500)+between(t,10.000,12.000))'"
        );
    }

    #[test]
    fn only_this_video_and_skippable_categories_are_used() {
        let json = r#"[
            {"videoID":"wanted","segments":[
                {"category":"sponsor","actionType":"skip","segment":[1.0,2.0]},
                {"category":"poi_highlight","actionType":"poi","segment":[3.0,4.0]},
                {"category":"intro","actionType":"skip","segment":[5.0,6.0]}
            ]},
            {"videoID":"other","segments":[
                {"category":"sponsor","actionType":"skip","segment":[7.0,8.0]}
            ]}
        ]"#;
        let entries: Vec<Entry> = serde_json::from_str(json).unwrap();
        assert_eq!(ranges_for(&entries, "wanted"), vec![(1.0, 2.0), (5.0, 6.0)]);
    }

    #[test]
    fn skipped_seconds_adds_the_ranges() {
        assert_eq!(skipped_seconds(&[(1.0, 3.5), (10.0, 12.0)]), 4.5);
    }

    #[test]
    #[ignore = "requires network access"]
    fn sponsorblock_returns_segments_for_a_known_video() {
        let ranges = fetch_segments("wWC8wVI4E3E");
        assert!(
            ranges.iter().any(|(start, end)| *start <= 7.8 && *end >= 20.8),
            "expected the marked sponsor range, got {ranges:?}"
        );
    }
}
