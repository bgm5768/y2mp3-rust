//! Make the assistant do exactly what was asked.
//!
//! Three layers:
//! 1. [`local_command`] answers short, clear player commands ("다음 곡",
//!    "볼륨 30", "1분 30초로") without asking the model at all.
//! 2. [`enforce`] corrects a model plan against the request: song counts,
//!    exact numbers, quoted titles, music vs. video, and steps nobody asked for.
//! 3. [`extract_json_object`] / [`num_field`] read answers that are not clean JSON.

use super::{AgentStep, AgentStepKind, PlanKind};

/// Mood / situation words: a request with one of these may pick any song.
const MOOD_WORDS: &[&str] = &[
    "기분", "분위기", "무드", "신나는", "신나", "슬픈", "우울", "꿀꿀", "잔잔", "행복",
    "출근", "퇴근", "공부", "카페", "드라이브", "운동", "새벽", "밤에", "비 오는", "비오는",
    "힙한", "감성", "일할", "일하는", "일하면서", "작업", "업무", "집중", "휴식", "쉬는",
    "편안", "편한", "잠들", "수면", "명상", "산책", "파티", "힐링", "설레",
    "청량", "몽환", "고요한", "조용한", "로파이", "lofi", "lo-fi", "추천", "듣기 좋은",
    "듣기좋은", "듣고 싶은 노래", "듣고싶은 노래", "bgm", "study", "workout", "relax", "chill",
    "sleep music", "rainy", "feel good", "mood", "vibe", "위로가", "위로되는", "위로 받",
];

/// Words that ask for songs similar to the current one or a named song.
const SIMILAR_WORDS: &[&str] = &[
    "유사", "비슷", "같은 느낌", "이런 느낌", "이 느낌", "비슷한 분위기", "연관",
    "similar", "more like", "like this",
];

fn has_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

/// True for mood / situation / recommendation requests such as
/// "일할 때 듣기 좋은 노래" or "잔잔한 노래 추천".
pub fn is_mood_request(text: &str) -> bool {
    has_any(&text.to_lowercase(), MOOD_WORDS)
}

/// True when the user asks for music similar to the current or a named song.
pub fn is_similar_request(text: &str) -> bool {
    has_any(&text.to_lowercase(), SIMILAR_WORDS)
}

/// True when the request describes a vibe/situation instead of naming a song.
pub fn is_theme_request(text: &str) -> bool {
    is_mood_request(text) || is_similar_request(text)
}

/// The song a "similar songs" request refers to ("멜라와 비슷한 노래" ->
/// "멜라"). `None` means the current song (or no seed was named).
pub fn similar_seed(request: &str) -> Option<String> {
    const CURRENT: &[&str] = &[
        "이 노래", "이 곡", "이노래", "이곡", "지금", "현재", "듣고 있는", "듣는 중", "방금",
        "this song", "current", "now playing",
    ];
    const MARKERS: &[&str] = &[
        "와 비슷", "과 비슷", "랑 비슷", "이랑 비슷", "하고 비슷", "와 유사", "과 유사",
        "랑 유사", "이랑 유사", "하고 유사", "같은 느낌", "같은 노래", "같은 곡",
        "비슷한 느낌", "비슷한 노래", "비슷한 곡", "비슷한", "유사한", "유사",
    ];
    const CONNECTORS: &[&str] = &["그리고", "하고", "이랑", "와", "과", "랑"];
    // ASCII-only lowercase keeps byte offsets identical to `request`, so the
    // slice below can never split a multi-byte character.
    let lower: String = request.chars().map(|c| c.to_ascii_lowercase()).collect();
    for marker in MARKERS {
        let Some(pos) = lower.find(marker) else { continue };
        if pos == 0 {
            return None;
        }
        let mut prefix = request[..pos].trim();
        for _ in 0..2 {
            prefix = prefix
                .trim_end_matches(|c: char| c.is_whitespace() || c == ',');
            if let Some(head) = CONNECTORS
                .iter()
                .find_map(|connector| prefix.strip_suffix(connector))
            {
                prefix = head.trim();
            } else {
                break;
            }
        }
        let seed = prefix
            .trim_matches(|c: char| !c.is_alphanumeric())
            .trim();
        if seed.chars().count() < 2 {
            return None;
        }
        let seed_lower = seed.to_lowercase();
        if CURRENT.iter().any(|word| {
            seed_lower == *word
                || seed_lower.starts_with(word)
                || seed_lower.ends_with(word)
        }) {
            return None;
        }
        return Some(seed.to_string());
    }
    None
}

/// Korean number words used with "곡" / "개".
fn korean_number(word: &str) -> Option<usize> {
    Some(match word {
        "한" | "하나" => 1,
        "두" | "둘" => 2,
        "세" | "셋" | "석" => 3,
        "네" | "넷" | "넉" => 4,
        "다섯" => 5,
        "여섯" => 6,
        "일곱" => 7,
        "여덟" => 8,
        "아홉" => 9,
        "열" => 10,
        _ => return None,
    })
}

/// "3곡", "5개", "세 곡", "두개", "top 10" -> the number of songs asked for.
pub fn requested_count(request: &str) -> Option<usize> {
    let lower = request.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let units = ["곡", "개", "songs", "song", "tracks"];

    let unit_at = |pos: usize| -> bool {
        let mut p = pos;
        while p < chars.len() && chars[p] == ' ' {
            p += 1;
        }
        let rest: String = chars[p..].iter().collect();
        units.iter().any(|unit| rest.starts_with(unit))
    };

    // Digits followed by a unit.
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let number: String = chars[start..i].iter().collect();
            let prefix: String = chars[..start].iter().collect();
            let after_top = prefix.trim_end().ends_with("top");
            if unit_at(i) || after_top {
                if let Ok(n) = number.parse::<usize>() {
                    if (1..=20).contains(&n) {
                        return Some(n);
                    }
                }
            }
        } else {
            i += 1;
        }
    }

    // Number words followed by a unit ("세 곡", "두개").
    for word in lower.split(|c: char| c.is_whitespace() || c.is_ascii_punctuation()) {
        for unit in ["곡", "개"] {
            if let Some(head) = word.strip_suffix(unit) {
                if let Some(n) = korean_number(head) {
                    return Some(n);
                }
            }
        }
    }
    let words: Vec<&str> = lower.split_whitespace().collect();
    for pair in words.windows(2) {
        if pair[1].starts_with('곡') || pair[1].starts_with('개') {
            if let Some(n) = korean_number(pair[0]) {
                return Some(n);
            }
        }
    }
    None
}

/// "첫 번째", "두 번째", "2번", "second" -> 0-based index (0..=9).
pub fn ordinal_index(request: &str) -> Option<usize> {
    let lower = request.to_lowercase();
    const PATTERNS: &[(&[&str], usize)] = &[
        (&["첫 번째", "첫번째", "첫 곡", "첫곡", "1번", "1번째", "first", "1st"], 0),
        (&["두 번째", "두번째", "2번", "2번째", "second", "2nd"], 1),
        (&["세 번째", "세번째", "3번", "3번째", "third", "3rd"], 2),
        (&["네 번째", "네번째", "4번", "4번째", "fourth", "4th"], 3),
        (&["다섯 번째", "다섯번째", "5번", "5번째", "fifth", "5th"], 4),
    ];
    // "11번" is not "1번".
    let named = |word: &str| {
        lower.match_indices(word).any(|(at, _)| {
            !word.starts_with(|c: char| c.is_ascii_digit())
                || !lower[..at].ends_with(|c: char| c.is_ascii_digit())
        })
    };
    PATTERNS
        .iter()
        .find(|(words, _)| words.iter().any(|w| named(w)))
        .map(|(_, idx)| *idx)
}

/// Text inside quotes: '밤편지', "Love wins all", 「 」, “ ”.
pub fn quoted_title(request: &str) -> Option<String> {
    let pairs = [('\'', '\''), ('"', '"'), ('‘', '’'), ('“', '”'), ('「', '」'), ('『', '』')];
    for (open, close) in pairs {
        if let Some(start) = request.find(open) {
            let rest = &request[start + open.len_utf8()..];
            if let Some(end) = rest.find(close) {
                let inner = rest[..end].trim();
                if !inner.is_empty() && inner.chars().count() <= 80 {
                    return Some(inner.to_string());
                }
            }
        }
    }
    None
}

/// Whole number at the start of `text`, with its length in bytes.
fn leading_number(text: &str) -> Option<(f32, usize)> {
    let end = text
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.'))
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    if end == 0 {
        return None;
    }
    text[..end].parse::<f32>().ok().map(|n| (n, end))
}

/// "볼륨 30", "소리 50%", "음량을 70으로", "볼륨 절반", "volume 70" -> 0.0..=1.0.
pub fn volume_from_request(request: &str) -> Option<f32> {
    let lower = request.to_lowercase();
    if has_any(&lower, &["음소거", "무음", "mute"]) && !has_any(&lower, &["해제", "풀어", "unmute"]) {
        return Some(0.0);
    }
    let has_vol_word = has_any(&lower, &["볼륨", "소리", "음량", "volume"]);
    let has_word = |words: &[&str]| super::has_ascii_word(&lower, words);
    if has_vol_word
        && (has_any(&lower, &["최대", "만땅", "풀로", "풀볼륨", "풀 볼륨"]) || has_word(&["max", "full"]))
    {
        return Some(1.0);
    }
    if has_vol_word && (has_any(&lower, &["절반", "반으로", "반만"]) || has_word(&["half"])) {
        return Some(0.5);
    }
    if has_vol_word && (lower.contains("최소") || has_word(&["min"])) {
        return Some(0.0);
    }
    for key in ["볼륨", "소리", "음량", "volume"] {
        let Some(pos) = lower.find(key) else { continue };
        let rest = &lower[pos + key.len()..];
        // Skip particles, prepositions and spaces: "볼륨을 30으로", "set volume to 70%".
        let rest = rest
            .trim_start_matches(|c: char| c == ' ' || c == '을' || c == '를' || c == '은' || c == '는' || c == ':')
            .trim_start();
        let rest = rest.strip_prefix("to").map(|s| s.trim_start()).unwrap_or(rest);
        let rest = rest.strip_prefix("at").map(|s| s.trim_start()).unwrap_or(rest);
        if let Some((n, _)) = leading_number(rest) {
            let value = if n > 1.0 { n / 100.0 } else { n };
            return Some(value.clamp(0.0, 1.0));
        }
    }
    None
}

/// "볼륨 올려 / 키워 / 크게" -> +1, "내려 / 줄여 / 작게" -> -1.
fn volume_direction(text: &str) -> Option<i8> {
    if has_any(text, &["louder"]) {
        return Some(1);
    }
    if has_any(text, &["quieter", "softer"]) {
        return Some(-1);
    }
    if !has_any(text, &["볼륨", "소리", "음량", "volume"]) {
        return None;
    }
    if has_any(text, &["올려", "키워", "크게", "높여", "더 크게", "up"]) {
        Some(1)
    } else if has_any(text, &["내려", "줄여", "작게", "낮춰", "더 작게", "down"]) {
        Some(-1)
    } else {
        None
    }
}

/// Relative volume step size from adjectives ("조금" -> 0.05, "많이" -> 0.2).
pub fn volume_delta(text: &str) -> f32 {
    if has_any(text, &["조금", "살짝", "약간", "쪼금", "little", "slightly", "bit"]) {
        0.05
    } else if has_any(text, &["많이", "확", "대폭", "훨씬", "훨", "lot", "much"]) {
        0.2
    } else {
        0.1
    }
}

/// "1:30" or "01:02:03" timestamp inside `text`, and the text after it.
fn colon_time_in(text: &str) -> Option<(f32, &str)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        let mut parts: Vec<f32> = Vec::new();
        let mut ok = true;
        loop {
            let d_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == d_start {
                ok = false;
                break;
            }
            let val = text[d_start..i].parse::<f32>().ok().unwrap_or(-1.0);
            if val < 0.0 {
                ok = false;
                break;
            }
            parts.push(val);
            if i < bytes.len() && bytes[i] == b':' {
                i += 1;
            } else {
                break;
            }
        }
        if ok && (parts.len() == 2 || parts.len() == 3) {
            let valid_tail = parts[1..].iter().all(|&p| p < 60.0);
            if valid_tail {
                let total = if parts.len() == 2 {
                    parts[0] * 60.0 + parts[1]
                } else {
                    parts[0] * 3600.0 + parts[1] * 60.0 + parts[2]
                };
                return Some((total, &text[i..]));
            }
        }
        if i == start {
            i += 1;
        }
    }
    None
}

/// A time in the request: "1분 30초", "90초", "2분", "1:30", "30s", "1 min".
fn time_in(text: &str) -> Option<f32> {
    if let Some((secs, _)) = colon_time_in(text) {
        return Some(secs);
    }
    let mut minutes = None;
    let mut seconds = None;
    let mut hours = None;
    let mut rest = text;
    while !rest.is_empty() {
        if let Some((n, len)) = leading_number(rest) {
            let after = rest[len..].trim_start();
            if after.starts_with("시간") || after.starts_with("hr") || after.starts_with("hour") {
                hours = Some(n);
            } else if after.starts_with('분') || after.starts_with("min") {
                minutes = Some(n);
            } else if after.starts_with('초') || after.starts_with("sec") {
                seconds = Some(n);
            } else if let Some(tail) = after.strip_prefix('s') {
                if tail.chars().next().map(|c| !c.is_ascii_alphabetic()).unwrap_or(true) {
                    seconds = Some(n);
                }
            } else if let Some(tail) = after.strip_prefix('m') {
                if tail.chars().next().map(|c| !c.is_ascii_alphabetic()).unwrap_or(true) {
                    minutes = Some(n);
                }
            }
            rest = &rest[len..];
        } else {
            let mut chars = rest.chars();
            chars.next();
            rest = chars.as_str();
        }
    }
    match (hours, minutes, seconds) {
        (None, None, None) => None,
        (h, m, s) => Some(h.unwrap_or(0.0) * 3600.0 + m.unwrap_or(0.0) * 60.0 + s.unwrap_or(0.0)),
    }
}

/// Song length in seconds: "30초", "1분 30초", "45 second", "1 min".
pub fn duration_from_request(request: &str) -> Option<f32> {
    let lower = request.to_lowercase();
    let mut total = 0.0f32;
    let mut found = false;
    let mut index = 0usize;
    while index < lower.len() {
        let Some(ch) = lower[index..].chars().next() else {
            break;
        };
        if !ch.is_ascii_digit() {
            index += ch.len_utf8();
            continue;
        }
        if index > 0 {
            let prev = lower[..index].chars().next_back().unwrap_or(' ');
            if prev.is_alphabetic() {
                index += ch.len_utf8();
                continue;
            }
        }
        let Some((number, len)) = leading_number(&lower[index..]) else {
            index += ch.len_utf8();
            continue;
        };
        let after = lower[index + len..].trim_start();
        let mut multiplier: Option<f32> = None;
        for (unit, mult) in [("시간", 3600.0f32), ("분", 60.0), ("초", 1.0)] {
            if after.starts_with(unit) {
                multiplier = Some(mult);
                break;
            }
        }
        if multiplier.is_none() {
            let english: &[(&str, f32)] = &[
                ("hours", 3600.0),
                ("hour", 3600.0),
                ("hrs", 3600.0),
                ("hr", 3600.0),
                ("minutes", 60.0),
                ("minute", 60.0),
                ("mins", 60.0),
                ("min", 60.0),
                ("seconds", 1.0),
                ("second", 1.0),
                ("secs", 1.0),
                ("sec", 1.0),
                ("s", 1.0),
            ];
            for (unit, mult) in english {
                if let Some(rest) = after.strip_prefix(unit) {
                    let boundary_ok = match rest.chars().next() {
                        None => true,
                        Some(next) => !next.is_ascii_alphabetic(),
                    };
                    if boundary_ok {
                        multiplier = Some(*mult);
                        break;
                    }
                }
            }
        }
        if let Some(mult) = multiplier {
            total += number * mult;
            found = true;
        }
        index += len;
    }
    if found && total > 0.0 {
        Some(total)
    } else {
        None
    }
}

/// How the request wants to move in the song.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SeekRequest {
    To(f32),
    Forward(f32),
    Back(f32),
}

/// "1분 30초로", "1:30으로", "30초 앞으로", "10초 뒤로", "처음부터", "skip 30s".
pub fn seek_from_request(request: &str) -> Option<SeekRequest> {
    let lower = request.to_lowercase();
    if has_any(
        &lower,
        &["처음부터", "처음으로", "맨 앞으로", "맨처음", "초반으로", "from the beginning", "from start"],
    ) {
        return Some(SeekRequest::To(0.0));
    }
    let time = time_in(&lower)?;
    // "1:30으로", or nothing but the time. "새벽 2:30에 어울리는 노래" is no jump.
    let names_spot = colon_time_in(&lower).is_some_and(|(_, tail)| {
        let tail = tail.trim();
        tail.is_empty()
            || ["으로", "로", "부터", "지점", "에서"].iter().any(|w| tail.starts_with(w))
    });
    // "1분 30초로 넘겨" names the spot, so it is not a jump forward.
    if has_any(
        &lower,
        &["초로", "분으로", "초부터", "분부터", "초 지점", "분 지점", "초에서", "분에서", "jump to", "go to", "seek to"],
    ) || names_spot
    {
        return Some(SeekRequest::To(time));
    }
    if has_any(&lower, &["앞으로", "넘겨", "건너", "뛰어", "빨리", "스킵", "forward", "skip", "ahead"]) {
        return Some(SeekRequest::Forward(time));
    }
    if has_any(&lower, &["뒤로", "되감", "전으로", "돌려", "감아", "back", "rewind"]) {
        return Some(SeekRequest::Back(time));
    }
    if has_any(&lower, &["이동", "seek", "jump"]) {
        return Some(SeekRequest::To(time));
    }
    None
}

pub fn seek_step(seek: SeekRequest) -> AgentStep {
    let (seconds, mode) = match seek {
        SeekRequest::To(s) => (s.max(0.0), ""),
        SeekRequest::Forward(s) => (s.max(0.0), "forward"),
        SeekRequest::Back(s) => (s.max(0.0), "back"),
    };
    AgentStep {
        kind: AgentStepKind::Seek,
        seconds,
        mode: mode.to_string(),
        ..Default::default()
    }
}

fn step(kind: AgentStepKind) -> AgentStep {
    AgentStep {
        kind,
        ..Default::default()
    }
}

/// Take off polite endings and punctuation: "다음 곡 틀어줘요!" -> "다음 곡 틀어".
fn bare_command(request: &str) -> String {
    let mut text = request.trim().to_lowercase();
    loop {
        let before = text.clone();
        text = text
            .trim_end_matches(|c: char| c.is_ascii_punctuation() || c == '~' || c == '…' || c.is_whitespace())
            .to_string();
        for ending in [
            "해주세요", "해 주세요", "해줄래요", "해줄래", "줄래요", "줄래", "주세요", "부탁해요",
            "부탁해", "부탁", "해줘요", "해 줘", "해줘", "해줘라", "줘라", "주라", "줘요", "줘",
            "해봐", "봐줘", "해라", "하라", "해요", "요", "please",
        ] {
            if let Some(head) = text.strip_suffix(ending) {
                text = head.trim_end().to_string();
                break;
            }
        }
        for filler in ["좀 ", "제발 ", "잠시만 ", "이제 "] {
            if let Some(rest) = text.strip_prefix(filler) {
                text = rest.trim_start().to_string();
                break;
            }
        }
        if text == before {
            break;
        }
    }
    text.trim().to_string()
}

/// True when the request only forbids something. "영상은 받지 말고 음악만 받아줘"
/// still asks for a download, so it does not count.
fn refused(lower: &str, negations: &[&str], verbs: &[&str]) -> bool {
    let mut rest = lower.to_string();
    for negation in negations {
        rest = rest.replace(negation, " ");
    }
    rest != lower && !has_any(&rest, verbs)
}

/// "받지 마", "don't download": nothing may be downloaded.
pub fn refuses_download(lower: &str) -> bool {
    refused(
        lower,
        &[
            "다운받지 마", "다운받지 말", "다운로드하지 마", "다운로드하지 말", "저장하지 마",
            "저장하지 말", "내려받지 마", "내려받지 말", "받지 마", "받지 말", "받지마",
            "don't download", "do not download",
        ],
        &["받아", "받고", "받기", "다운로드", "다운해", "저장", "download"],
    )
}

/// Short, clear player commands handled without the model.
///
/// Returns `None` for anything that is not plainly one command, so songs,
/// moods and longer sentences still go to the assistant.
pub fn local_command(request: &str) -> Option<Vec<AgentStep>> {
    let text = bare_command(request);
    if text.is_empty() || text.chars().count() > 28 {
        return None;
    }
    let is = |options: &[&str]| options.iter().any(|option| text == *option);

    if is(&[
        "일시정지", "일시 정지", "일시정지 해", "멈춰", "잠깐 멈춰", "잠시 멈춰", "잠깐만", "pause",
    ]) {
        return Some(vec![step(AgentStepKind::Pause)]);
    }
    if is(&[
        "다시 재생", "재생", "계속", "계속 재생", "이어서 재생", "이어서 틀어", "이어 재생",
        "이어 듣기", "이어듣기", "다시 틀어", "다시 시작", "일시정지 해제", "일시정지 풀어",
        "멈춤 해제", "resume", "unpause", "재개", "play",
    ]) {
        return Some(vec![step(AgentStepKind::Resume)]);
    }
    if is(&[
        "정지", "중지", "재생 중지", "그만", "노래 꺼", "음악 꺼", "노래 중지", "음악 중지",
        "노래 그만", "음악 그만", "stop", "꺼",
    ]) {
        return Some(vec![step(AgentStepKind::Stop)]);
    }
    if is(&[
        "다음", "다음 곡", "다음곡", "다음 노래", "다음노래", "다음 트랙", "다음 곡 틀어",
        "다음 노래 틀어", "다음 곡으로", "다음곡으로", "한 곡 넘겨", "한곡 넘겨", "스킵",
        "넘겨", "건너뛰어", "건너뛰기", "skip", "next", "next song", "next track",
    ]) {
        return Some(vec![step(AgentStepKind::Next)]);
    }
    if is(&[
        "이전", "이전 곡", "이전곡", "이전 노래", "이전노래", "전 곡", "전곡", "앞 곡", "앞곡",
        "이전 트랙", "이전 곡 틀어", "이전 노래 틀어", "이전 곡으로", "이전곡으로", "previous",
        "prev", "previous song", "previous track", "go back",
    ]) {
        return Some(vec![step(AgentStepKind::Previous)]);
    }
    if is(&[
        "큐 비워", "큐 비우기", "큐 초기화", "재생목록 비워", "재생 목록 비워", "clear queue",
    ]) {
        return Some(vec![step(AgentStepKind::QueueClear)]);
    }
    if is(&[
        "자동 dj 꺼", "자동dj 꺼", "자동 디제이 꺼", "자동 dj 종료", "자동dj 종료", "라디오 꺼",
        "라디오 종료", "라디오 그만", "자동 재생 꺼", "자동재생 꺼", "자동 재생 중지", "자동 추천 꺼",
        "stop radio", "auto dj off", "autodj off", "turn off radio",
    ]) {
        return Some(vec![AgentStep {
            kind: AgentStepKind::AutoDj,
            enabled: false,
            ..Default::default()
        }]);
    }
    if is(&[
        "지금 뭐야", "지금 뭐 나와", "지금 뭐나와", "지금 무슨 노래", "지금 무슨 곡",
        "지금 나오는 노래", "지금 재생 중인 곡", "이 노래 뭐야", "이 곡 뭐야", "무슨 노래야",
        "무슨 곡이야", "방금 그 노래 뭐야", "방금 뭐 나왔어", "현재 곡", "현재곡",
        "now playing", "what's playing", "what song is this",
    ]) {
        return Some(vec![step(AgentStepKind::NowPlaying)]);
    }
    if is(&[
        "내 음악 몇 곡", "라이브러리 몇 곡", "저장된 곡 몇 개", "총 몇 곡", "곡 몇 개",
        "how many songs",
    ]) {
        return Some(vec![step(AgentStepKind::LibrarySummary)]);
    }

    // Volume: only when the whole sentence is about the volume.
    let volume_only = text.starts_with("볼륨")
        || text.starts_with("소리")
        || text.starts_with("음량")
        || text.starts_with("volume")
        || text == "음소거"
        || text == "무음"
        || text == "mute"
        || text == "louder"
        || text == "quieter"
        || text == "softer";
    // "볼륨 낮추고 잔잔한 노래 틀어줘" asks for more than the volume.
    let asks_more = has_any(
        &text,
        &[
            "노래", "음악", "곡", "틀어", "재생", "들려", "받아", "다운", "정리", "그리고", "다음",
            "이전", "추천", "만들", "찾아", "play", "song", "music", " and ",
        ],
    );
    if volume_only && !asks_more {
        if let Some(value) = volume_from_request(&text) {
            return Some(vec![AgentStep {
                kind: AgentStepKind::Volume,
                value,
                ..Default::default()
            }]);
        }
        if let Some(direction) = volume_direction(&text) {
            return Some(vec![AgentStep {
                kind: AgentStepKind::Volume,
                value: volume_delta(&text),
                mode: if direction > 0 { "up" } else { "down" }.to_string(),
                ..Default::default()
            }]);
        }
    }

    // Moving in the song: the sentence holds a time (or "처음부터") and no title.
    if let Some(seek) = seek_from_request(&text) {
        let leftover: String = text
            .split_whitespace()
            .filter(|word| {
                !word.chars().any(|c| c.is_ascii_digit())
                    && !has_any(
                        word,
                        &[
                            "처음", "앞으로", "뒤로", "이동", "부터", "넘겨", "건너", "되감", "돌려",
                            "지점", "으로", "로", "틀어", "재생", "맨", "빨리", "감아", "다시", "스킵",
                            "skip", "forward", "back", "rewind", "jump", "seek", "go", "to", "from",
                            "the", "beginning", "start", "sec", "min", "hour",
                        ],
                    )
            })
            .collect();
        if leftover.is_empty() {
            return Some(vec![seek_step(seek)]);
        }
    }
    None
}

/// May a library search pick any song when nothing matches?
/// Only for moods and "anything from my library", never for a named song.
pub fn allows_random_pick(request: &str) -> bool {
    let lower = request.to_lowercase();
    if is_theme_request(request)
        || has_any(&lower, &["아무", "랜덤", "random", "섞어", "셔플", "전체", "아무거나"])
    {
        return true;
    }
    let title = super::extract_title(request).to_lowercase();
    let leftover: Vec<&str> = title
        .split_whitespace()
        .filter(|word| {
            !has_any(
                word,
                &["내", "음악", "노래", "곡", "라이브러리", "저장된", "가지고", "있는", "거", "것"],
            )
        })
        .collect();
    leftover.is_empty()
}

/// Correct the model's plan so it matches the request word for word.
pub fn enforce(request: &str, steps: &mut Vec<AgentStep>) {
    let lower = request.to_lowercase();
    let has = |words: &[&str]| has_any(&lower, words);

    // 1. Explicit negations win over everything else.
    let download_negated = refuses_download(&lower);
    let tidy_negated = refused(
        &lower,
        &[
            "정리하지 마", "정리하지 말", "정리 말", "태그하지 마", "태그하지 말", "건드리지 마",
            "건드리지 말", "변경하지 마", "변경하지 말", "옮기지 마", "옮기지 말", "don't tidy",
            "do not tidy", "don't organize", "do not organize",
        ],
        &["정리", "tidy", "organize"],
    );
    let play_negated = refused(
        &lower,
        &["틀지 마", "틀지 말", "틀지마", "재생하지 마", "재생하지 말", "don't play", "do not play"],
        &["틀어", "재생", "들려", "play"],
    );
    let stop_negated = refused(
        &lower,
        &[
            "끄지 마", "끄지 말", "끄지마", "멈추지 마", "멈추지 말", "멈추지마", "정지하지 마",
            "정지하지 말", "don't stop", "do not stop", "don't pause", "do not pause",
        ],
        &["꺼", "정지", "멈춰", "stop", "pause"],
    );
    let clear_negated = refused(
        &lower,
        &["비우지 마", "비우지 말", "초기화하지 마", "초기화하지 말", "don't clear", "do not clear"],
        &["비워", "초기화", "clear"],
    );
    let next_negated = refused(
        &lower,
        &["넘기지 마", "넘기지 말", "스킵하지 마", "스킵하지 말", "don't skip", "do not skip"],
        &["넘겨", "스킵", "다음 곡", "다음 노래", "skip", "next"],
    );

    // 2. Steps nobody asked for (or explicitly negated) are dropped.
    let asks_volume = has(&["볼륨", "소리", "음량", "음소거", "무음", "volume", "mute", "크게", "작게", "louder", "quieter"]);
    let asks_seek = seek_from_request(request).is_some()
        || has(&["처음부터", "처음으로", "앞으로", "뒤로", "이동", "건너", "되감", "seek"]);
    let radio_only = has(&["자동 재생", "자동재생", "자동 dj", "자동dj", "라디오", "auto dj", "autodj", "radio"])
        && !has(&["정지", "그만", "멈", "stop", "노래 꺼", "음악 꺼"]);
    let asks_stop = !stop_negated && !radio_only && has(&["정지", "중지", "그만", "꺼", "끄", "멈", "stop"]);
    let asks_pause = !stop_negated && has(&["일시", "멈", "잠깐", "잠시", "pause", "정지"]);
    let asks_tidy = !tidy_negated && has(&["정리", "태그", "중복", "rename", "tidy", "분류", "나눠", "나누"]);
    let asks_clear = !clear_negated
        && (has(&["비워", "비우", "초기화", "clear"])
            || (has(&["지워"]) && has(&["큐", "목록", "queue", "playlist"])));
    let asks_previous = has(&["이전", "전 곡", "전곡", "앞 곡", "앞곡", "아까", "previous", "prev", "되돌"]);
    let asks_generate = super::is_music_generation_request(request);
    steps.retain(|s| match s.kind {
        AgentStepKind::Download => !download_negated,
        AgentStepKind::Play => !play_negated,
        AgentStepKind::Next => !next_negated,
        AgentStepKind::Volume => asks_volume,
        AgentStepKind::Seek => asks_seek,
        AgentStepKind::Stop => asks_stop,
        AgentStepKind::Pause => asks_pause,
        AgentStepKind::Tidy => asks_tidy,
        AgentStepKind::QueueClear => asks_clear,
        AgentStepKind::Previous => asks_previous,
        AgentStepKind::GenerateMusic => asks_generate,
        _ => true,
    });

    // 3. Exact numbers from the request win over the model's guess.
    let request_volume = volume_from_request(request);
    let request_direction = volume_direction(&lower);
    let request_delta = volume_delta(&lower);
    for s in steps.iter_mut().filter(|s| s.kind == AgentStepKind::Volume) {
        if let Some(value) = request_volume {
            s.value = value;
            s.mode.clear();
        } else if let Some(direction) = request_direction {
            s.mode = if direction > 0 { "up" } else { "down" }.to_string();
            if s.value <= 0.0 || s.value > 0.5 || (request_delta - 0.1).abs() > 0.001 {
                s.value = request_delta;
            }
        } else if s.value > 1.0 {
            // "value": 80 means 80 %.
            s.value = (s.value / 100.0).clamp(0.0, 1.0);
        }
    }
    if let Some(seek) = seek_from_request(request) {
        for s in steps.iter_mut().filter(|s| s.kind == AgentStepKind::Seek) {
            *s = seek_step(seek);
        }
    }
    if let Some(duration) = duration_from_request(request) {
        for s in steps
            .iter_mut()
            .filter(|s| s.kind == AgentStepKind::GenerateMusic)
        {
            s.seconds = duration;
        }
    }

    // 3. A quoted title is the exact title.
    if let Some(title) = quoted_title(request) {
        for s in steps.iter_mut() {
            let searches = matches!(s.kind, AgentStepKind::SearchYoutube | AgentStepKind::SearchLibrary);
            let by_query = matches!(
                s.kind,
                AgentStepKind::Play | AgentStepKind::Download | AgentStepKind::QueueAdd
            ) && !s.query.trim().is_empty();
            if searches || by_query {
                s.query = title.clone();
            }
        }
    }

    // 4. Music unless a video was asked for.
    let wants_video = has(&["영상", "뮤비", "뮤직비디오", "mv", "video", "mp4", "직캠", "라이브 영상"]);
    for s in steps.iter_mut().filter(|s| s.kind == AgentStepKind::Download) {
        s.kind_hint = if wants_video { PlanKind::Video } else { PlanKind::Music };
    }

    // 5. "3곡 받아줘": exactly that many downloads, all different.
    if let Some(count) = requested_count(request) {
        enforce_count(count, steps);
    } else if let Some(idx) = ordinal_index(request) {
        // "두 번째 거 틀어줘", "2번 받아줘": target that exact result index.
        let mut picks: Vec<&mut AgentStep> = steps
            .iter_mut()
            .filter(|s| {
                matches!(
                    s.kind,
                    AgentStepKind::Play | AgentStepKind::Download | AgentStepKind::QueueAdd
                ) && (s.from == "last" || (!s.from.is_empty() && s.query.trim().is_empty()))
            })
            .collect();
        // "1번이랑 3번 받아줘" names several: the model's own numbers stay.
        if let [only] = picks.as_mut_slice() {
            only.index = idx;
        }
    }

    // Searches never ask for silly amounts.
    for s in steps.iter_mut() {
        if matches!(s.kind, AgentStepKind::SearchYoutube | AgentStepKind::SearchLibrary) {
            s.limit = s.limit.clamp(1, 20);
        }
    }
}

/// Make the plan download exactly `count` different songs.
fn enforce_count(count: usize, steps: &mut Vec<AgentStep>) {
    let downloads: Vec<usize> = steps
        .iter()
        .enumerate()
        .filter(|(_, s)| s.kind == AgentStepKind::Download)
        .map(|(i, _)| i)
        .collect();
    if downloads.is_empty() {
        return;
    }

    // All downloads must come from one search so they can be different results.
    let first = steps[downloads[0]].clone();
    let source_id = if !first.from.is_empty() {
        first.from.clone()
    } else if !first.query.trim().is_empty() {
        let mut n = steps.len() + 1;
        while steps.iter().any(|s| s.id == format!("r{n}")) {
            n += 1;
        }
        let id = format!("r{n}");
        steps.insert(
            downloads[0],
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: first.query.clone(),
                id: id.clone(),
                limit: count + 2,
                ..Default::default()
            },
        );
        id
    } else {
        return;
    };

    // Enough results to pick from.
    for s in steps.iter_mut() {
        if matches!(s.kind, AgentStepKind::SearchYoutube | AgentStepKind::SearchLibrary)
            && s.id == source_id
        {
            s.limit = s.limit.max(count + 2);
        }
    }

    // Replace the downloads with exactly `count` of them, indices 0..count.
    let insert_at = steps
        .iter()
        .position(|s| s.kind == AgentStepKind::Download)
        .unwrap_or(steps.len());
    steps.retain(|s| s.kind != AgentStepKind::Download);
    for index in 0..count {
        steps.insert(
            insert_at + index,
            AgentStep {
                kind: AgentStepKind::Download,
                from: source_id.clone(),
                query: String::new(),
                index,
                kind_hint: first.kind_hint,
                // Only the first song starts playing by itself.
                autoplay: first.autoplay && index == 0,
                ..Default::default()
            },
        );
    }
}

/// The first complete `{ ... }` object in a text ("네, {\"actions\":...} 입니다").
pub fn extract_json_object(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut start = None;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' if start.is_some() => in_string = true,
            b'{' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            b'}' if start.is_some() => {
                depth -= 1;
                if depth == 0 {
                    return start.map(|s| &text[s..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// A number that may also be written as a string ("0.8", "30%").
pub fn num_field(value: &serde_json::Value, key: &str) -> Option<f64> {
    match value.get(key)? {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.trim().trim_end_matches('%').trim().parse::<f64>().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(steps: &[AgentStep]) -> Vec<AgentStepKind> {
        steps.iter().map(|s| s.kind).collect()
    }

    #[test]
    fn a_partly_negated_request_keeps_the_part_that_was_asked() {
        let run = |request: &str, kind: AgentStepKind| {
            let mut steps = vec![AgentStep { kind, query: "x".into(), ..Default::default() }];
            enforce(request, &mut steps);
            steps.len()
        };
        assert_eq!(run("영상은 받지 말고 음악만 받아줘", AgentStepKind::Download), 1);
        assert_eq!(run("받지 말고 그냥 틀어줘", AgentStepKind::Download), 0);
        assert_eq!(run("시끄러운 건 틀지 말고 잔잔한 거 틀어줘", AgentStepKind::Play), 1);
        assert_eq!(run("틀지 말고 받기만 해줘", AgentStepKind::Play), 0);
    }

    #[test]
    fn times_and_numbers_that_are_not_commands_are_left_alone() {
        assert_eq!(seek_from_request("새벽 2:30에 어울리는 노래로 틀어줘"), None);
        assert_eq!(seek_from_request("1:30부터 틀어줘"), Some(SeekRequest::To(90.0)));
        assert_eq!(volume_from_request("풀벌레 소리 나는 노래 틀어줘"), None);
        assert_eq!(volume_from_request("볼륨 풀로"), Some(1.0));
        assert_eq!(ordinal_index("11번 틀어줘"), None);
        assert!(local_command("볼륨 50으로 하고 다음 곡 틀어줘").is_none());

        let pick = |index| AgentStep {
            kind: AgentStepKind::Download,
            from: "last".into(),
            index,
            ..Default::default()
        };
        let mut two = vec![pick(0), pick(2)];
        enforce("1번이랑 3번 받아줘", &mut two);
        assert_eq!((two[0].index, two[1].index), (0, 2));
        let mut one = vec![pick(0)];
        enforce("두 번째 거 받아줘", &mut one);
        assert_eq!(one[0].index, 1);
    }

    #[test]
    fn counts_songs_in_digits_and_words() {
        assert_eq!(requested_count("아이유 노래 3곡 받아줘"), Some(3));
        assert_eq!(requested_count("신나는 노래 5 곡 다운받아"), Some(5));
        assert_eq!(requested_count("세 곡만 받아줘"), Some(3));
        assert_eq!(requested_count("두개 받아줘"), Some(2));
        assert_eq!(requested_count("top 10 받아줘"), Some(10));
        assert_eq!(requested_count("밤편지 받아줘"), None);
        // Times and volumes are not counts.
        assert_eq!(requested_count("1분 30초로 이동"), None);
        assert_eq!(requested_count("볼륨 30"), None);
    }

    #[test]
    fn reads_quotes() {
        assert_eq!(quoted_title("'밤편지' 틀어줘").as_deref(), Some("밤편지"));
        assert_eq!(quoted_title("\"Love wins all\" 받아줘").as_deref(), Some("Love wins all"));
        assert_eq!(quoted_title("「夜に駆ける」 틀어").as_deref(), Some("夜に駆ける"));
        assert_eq!(quoted_title("밤편지 틀어줘"), None);
    }

    #[test]
    fn reads_volume_and_time() {
        assert_eq!(volume_from_request("볼륨 30"), Some(0.3));
        assert_eq!(volume_from_request("소리 50%로 해줘"), Some(0.5));
        assert_eq!(volume_from_request("음량을 70으로"), Some(0.7));
        assert_eq!(volume_from_request("음소거"), Some(0.0));
        assert_eq!(volume_from_request("볼륨 올려줘"), None);
        assert_eq!(seek_from_request("1분 30초로 이동"), Some(SeekRequest::To(90.0)));
        assert_eq!(seek_from_request("30초 앞으로"), Some(SeekRequest::Forward(30.0)));
        assert_eq!(seek_from_request("10초 뒤로 돌려줘"), Some(SeekRequest::Back(10.0)));
        assert_eq!(seek_from_request("처음부터"), Some(SeekRequest::To(0.0)));
        assert_eq!(seek_from_request("3분 카레 노래"), None);
    }

    #[test]
    fn handles_plain_commands_locally() {
        assert_eq!(kinds(&local_command("다음 곡").unwrap()), vec![AgentStepKind::Next]);
        assert_eq!(kinds(&local_command("다음 곡 틀어줘!").unwrap()), vec![AgentStepKind::Next]);
        assert_eq!(kinds(&local_command("일시정지 해줘").unwrap()), vec![AgentStepKind::Pause]);
        assert_eq!(kinds(&local_command("멈춰").unwrap()), vec![AgentStepKind::Pause]);
        assert_eq!(kinds(&local_command("이전 곡").unwrap()), vec![AgentStepKind::Previous]);
        let volume = local_command("볼륨 30으로 해줘").unwrap();
        assert_eq!(volume[0].kind, AgentStepKind::Volume);
        assert!((volume[0].value - 0.3).abs() < 0.001);
        let louder = local_command("소리 좀 키워줘").unwrap();
        assert_eq!(louder[0].mode, "up");
        let seek = local_command("1분 30초로 이동해줘").unwrap();
        assert_eq!(seek[0].kind, AgentStepKind::Seek);
        assert_eq!(seek[0].seconds, 90.0);
        let colon_seek = local_command("1:30으로 이동").unwrap();
        assert_eq!(colon_seek[0].kind, AgentStepKind::Seek);
        assert_eq!(colon_seek[0].seconds, 90.0);
        let back = local_command("10초 뒤로").unwrap();
        assert_eq!(back[0].mode, "back");
        let radio_off = local_command("라디오 꺼줘").unwrap();
        assert_eq!(radio_off[0].kind, AgentStepKind::AutoDj);
        assert!(!radio_off[0].enabled);
        assert_eq!(kinds(&local_command("지금 뭐 나와?").unwrap()), vec![AgentStepKind::NowPlaying]);
        assert_eq!(kinds(&local_command("이 노래 뭐야").unwrap()), vec![AgentStepKind::NowPlaying]);
        assert_eq!(kinds(&local_command("next track").unwrap()), vec![AgentStepKind::Next]);
        let small_up = local_command("볼륨 조금만 키워줘").unwrap();
        assert_eq!(small_up[0].mode, "up");
        assert!((small_up[0].value - 0.05).abs() < 0.001);
        let half = local_command("볼륨 절반으로 해줘").unwrap();
        assert!((half[0].value - 0.5).abs() < 0.001);
    }

    #[test]
    fn leaves_songs_and_sentences_to_the_assistant() {
        assert!(local_command("밤편지 틀어줘").is_none());
        assert!(local_command("다음 곡은 아이유 노래로 틀어줘").is_none());
        assert!(local_command("잔잔한 노래 틀어줘").is_none());
        assert!(local_command("3분 카레 노래 틀어줘").is_none());
        assert!(local_command("볼륨 낮춰주고 잔잔한 노래 틀어줘 그리고 정리해줘").is_none());
    }

    #[test]
    fn exact_count_of_downloads() {
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: "아이유".into(),
                id: "r1".into(),
                limit: 3,
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::Download,
                from: "r1".into(),
                autoplay: true,
                ..Default::default()
            },
        ];
        enforce("아이유 노래 4곡 받고 틀어줘", &mut steps);
        let downloads: Vec<&AgentStep> =
            steps.iter().filter(|s| s.kind == AgentStepKind::Download).collect();
        assert_eq!(downloads.len(), 4);
        assert_eq!(downloads.iter().map(|s| s.index).collect::<Vec<_>>(), vec![0, 1, 2, 3]);
        assert!(downloads[0].autoplay && !downloads[1].autoplay);
        assert!(steps[0].limit >= 6);

        // Too many downloads are cut back.
        let mut steps = vec![
            AgentStep { kind: AgentStepKind::SearchYoutube, query: "jpop".into(), id: "r1".into(), ..Default::default() },
            AgentStep { kind: AgentStepKind::Download, from: "r1".into(), index: 0, ..Default::default() },
            AgentStep { kind: AgentStepKind::Download, from: "r1".into(), index: 1, ..Default::default() },
            AgentStep { kind: AgentStepKind::Download, from: "r1".into(), index: 2, ..Default::default() },
        ];
        enforce("jpop 2곡만 받아줘", &mut steps);
        assert_eq!(steps.iter().filter(|s| s.kind == AgentStepKind::Download).count(), 2);

        // A query download gets its own search so the songs differ.
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::Download,
            query: "뉴진스".into(),
            ..Default::default()
        }];
        enforce("뉴진스 노래 두 곡 받아줘", &mut steps);
        assert_eq!(steps[0].kind, AgentStepKind::SearchYoutube);
        assert_eq!(steps[0].query, "뉴진스");
        assert_eq!(steps.iter().filter(|s| s.kind == AgentStepKind::Download).count(), 2);
    }

    #[test]
    fn drops_steps_nobody_asked_for() {
        let mut steps = vec![
            AgentStep { kind: AgentStepKind::SearchYoutube, query: "밤편지".into(), id: "r1".into(), ..Default::default() },
            AgentStep { kind: AgentStepKind::Download, from: "r1".into(), ..Default::default() },
            AgentStep { kind: AgentStepKind::Tidy, ..Default::default() },
            AgentStep { kind: AgentStepKind::Volume, value: 0.5, ..Default::default() },
            AgentStep { kind: AgentStepKind::QueueClear, ..Default::default() },
        ];
        enforce("밤편지 받아줘", &mut steps);
        assert_eq!(kinds(&steps), vec![AgentStepKind::SearchYoutube, AgentStepKind::Download]);
    }

    #[test]
    fn numbers_and_titles_follow_the_request() {
        let mut steps = vec![AgentStep { kind: AgentStepKind::Volume, value: 80.0, ..Default::default() }];
        enforce("볼륨 좀 맞춰줘", &mut steps);
        assert!((steps[0].value - 0.8).abs() < 0.001);

        let mut steps = vec![AgentStep { kind: AgentStepKind::Volume, value: 0.5, ..Default::default() }];
        enforce("볼륨 20으로 하고 다음 곡", &mut steps);
        assert!((steps[0].value - 0.2).abs() < 0.001);

        let mut steps = vec![AgentStep { kind: AgentStepKind::Seek, seconds: 30.0, ..Default::default() }];
        enforce("2분 10초로 넘겨서 들려줘", &mut steps);
        assert_eq!(steps[0].seconds, 130.0);
        assert_eq!(steps[0].mode, "");

        let mut steps = vec![AgentStep { kind: AgentStepKind::Seek, seconds: 30.0, ..Default::default() }];
        enforce("기분 좋은 노래 틀어줘", &mut steps);
        assert!(steps.is_empty());

        let mut steps = vec![AgentStep {
            kind: AgentStepKind::SearchYoutube,
            query: "밤 편지 아이유 노래".into(),
            id: "r1".into(),
            ..Default::default()
        }];
        enforce("'밤편지' 받아줘", &mut steps);
        assert_eq!(steps[0].query, "밤편지");
    }

    #[test]
    fn video_only_when_asked() {
        let mut steps = vec![AgentStep {
            kind: AgentStepKind::Download,
            from: "r1".into(),
            kind_hint: PlanKind::Video,
            ..Default::default()
        }];
        enforce("밤편지 받아줘", &mut steps);
        assert_eq!(steps[0].kind_hint, PlanKind::Music);
        enforce("밤편지 뮤비 받아줘", &mut steps);
        assert_eq!(steps[0].kind_hint, PlanKind::Video);
    }

    #[test]
    fn random_pick_only_for_moods() {
        assert!(allows_random_pick("잔잔한 노래 틀어줘"));
        assert!(allows_random_pick("일할 때 듣기 좋은 노래"));
        assert!(allows_random_pick("유사한 노래 틀어줘"));
        assert!(allows_random_pick("내 음악 틀어줘"));
        assert!(allows_random_pick("아무거나 틀어줘"));
        assert!(!allows_random_pick("내 음악에서 밤편지 틀어줘"));
        assert!(!allows_random_pick("Love wins all 틀어줘"));
        assert!(!allows_random_pick("멜라 틀어줘"));
    }

    #[test]
    fn detects_mood_and_similar_requests() {
        assert!(is_mood_request("일할때 듣기좋은 노래를 틀어줘"));
        assert!(is_mood_request("일할 때 듣기 좋은 노래"));
        assert!(is_mood_request("잔잔한 노래 추천해줘"));
        assert!(!is_mood_request("멜라 틀어줘"));
        assert!(!is_mood_request("아이유 밤편지"));

        assert!(is_similar_request("유사한 노래 틀어줘"));
        assert!(is_similar_request("멜라와 비슷한 노래"));
        assert!(is_theme_request("일할 때 듣기 좋은 노래"));
        assert!(is_theme_request("유사한 노래 틀어줘"));
        assert!(!is_theme_request("밤편지 받아줘"));
    }

    #[test]
    fn reads_the_similar_song_seed() {
        assert_eq!(similar_seed("멜라와 비슷한 노래 틀어줘").as_deref(), Some("멜라"));
        assert_eq!(similar_seed("멜라하고 비슷한 노래").as_deref(), Some("멜라"));
        assert_eq!(similar_seed("멜라랑 유사한 곡").as_deref(), Some("멜라"));
        assert_eq!(similar_seed("멜라와 같은 느낌의 노래").as_deref(), Some("멜라"));
        assert_eq!(similar_seed("유사한 노래 틀어줘"), None);
        assert_eq!(similar_seed("이 노래와 비슷한 노래"), None);
        assert_eq!(similar_seed("지금 듣고 있는 노래랑 비슷한 곡"), None);
        assert_eq!(similar_seed("현재 곡과 비슷한 노래"), None);
    }

    #[test]
    fn full_plan_from_a_chatty_answer() {
        let answer = "알겠어요! 이렇게 할게요\n```json\n{\"actions\":[{\"type\":\"search_youtube\",\"query\":\"아이유\",\"limit\":\"3\",\"id\":\"r1\"},{\"type\":\"download\",\"from\":\"r1\",\"index\":0,\"kind\":\"video\"},{\"type\":\"volume\",\"value\":50}],\"reply\":\"받을게요\"}\n```";
        let (mut steps, reply) = super::super::parse_agent_checked(answer).expect("plan");
        assert_eq!(reply, "받을게요");
        let request = "아이유 노래 3곡 받아줘";
        super::super::apply_intent_fallback(request, &mut steps);
        enforce(request, &mut steps);
        let downloads: Vec<&AgentStep> =
            steps.iter().filter(|s| s.kind == AgentStepKind::Download).collect();
        assert_eq!(downloads.len(), 3);
        assert!(downloads.iter().all(|s| s.kind_hint == PlanKind::Music && s.from == "r1"));
        assert!(!steps.iter().any(|s| s.kind == AgentStepKind::Volume));
        assert!(super::super::parse_agent_checked("죄송해요, 잘 모르겠어요").is_none());
    }

    #[test]
    fn finds_json_inside_text() {
        let text = "네! 계획은 이렇습니다 {\"actions\":[{\"type\":\"next\"}],\"reply\":\"넘길게요 {ok}\"} 끝";
        let json = extract_json_object(text).unwrap();
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(value["actions"][0]["type"], "next");
        let number: serde_json::Value = serde_json::json!({"value": "0.7", "seconds": "30%"});
        assert_eq!(num_field(&number, "value"), Some(0.7));
        assert_eq!(num_field(&number, "seconds"), Some(30.0));
    }

    #[test]
    fn reads_requested_song_duration() {
        assert_eq!(duration_from_request("30초짜리 노래 만들어줘"), Some(30.0));
        assert_eq!(duration_from_request("1분 30초 발라드 만들어줘"), Some(90.0));
        assert_eq!(duration_from_request("2분짜리 재즈"), Some(120.0));
        assert_eq!(duration_from_request("make a 45 second lofi song"), Some(45.0));
        assert_eq!(duration_from_request("1 minute jazz tune"), Some(60.0));
        assert_eq!(duration_from_request("2 min piano"), Some(120.0));
        assert_eq!(duration_from_request("신나는 노래 만들어줘"), None);
        assert_eq!(duration_from_request("3곡 받아줘"), None);
    }

    #[test]
    fn keeps_generate_music_only_when_asked() {
        let mut steps = vec![
            AgentStep {
                kind: AgentStepKind::SearchYoutube,
                query: "jazz".into(),
                id: "r1".into(),
                ..Default::default()
            },
            AgentStep {
                kind: AgentStepKind::GenerateMusic,
                query: "jazz piano".into(),
                seconds: 10.0,
                ..Default::default()
            },
        ];
        enforce("잔잔한 피아노 45초 만들어줘", &mut steps);
        let generate: Vec<_> = steps
            .iter()
            .filter(|s| s.kind == AgentStepKind::GenerateMusic)
            .collect();
        assert_eq!(generate.len(), 1);
        assert_eq!(generate[0].seconds, 45.0);
        assert_eq!(generate[0].query, "jazz piano");

        let mut steps = vec![AgentStep {
            kind: AgentStepKind::GenerateMusic,
            query: "jazz".into(),
            ..Default::default()
        }];
        enforce("밤편지 틀어줘", &mut steps);
        assert!(steps.is_empty());
    }
}
