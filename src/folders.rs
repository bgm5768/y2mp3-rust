//! Folder management for the music library.
//!
//! The folder structure is the library (there are no playlists), so these
//! helpers create, rename and delete folders and move songs between them.
//! Nothing here deletes a music file: removing a folder first moves its
//! songs to the parent folder, and a folder that holds other files is left
//! alone.

use std::path::{Path, PathBuf};

use crate::library::{self, Track};

/// Characters Windows does not allow in a file or folder name.
const INVALID_CHARS: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// Names Windows reserves for devices.
const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Result of a batch move.
#[derive(Debug, Default)]
pub struct MoveReport {
    /// (old path, new path)
    pub moved: Vec<(String, String)>,
    /// Songs that were already in the target folder.
    pub skipped: usize,
    /// (path, error)
    pub failed: Vec<(String, String)>,
}

/// Check a folder name typed by the user. Returns the trimmed name.
pub fn validate_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("폴더 이름을 입력해주세요.".into());
    }
    if name == "." || name == ".." {
        return Err("이 이름은 쓸 수 없어요.".into());
    }
    if let Some(bad) = name.chars().find(|c| INVALID_CHARS.contains(c) || c.is_control()) {
        return Err(format!("폴더 이름에 '{bad}' 문자는 쓸 수 없어요."));
    }
    if name.ends_with('.') {
        return Err("폴더 이름은 마침표로 끝날 수 없어요.".into());
    }
    if name.chars().count() > 120 {
        return Err("폴더 이름이 너무 길어요.".into());
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return Err("Windows에서 쓸 수 없는 이름이에요.".into());
    }
    Ok(name.to_string())
}

/// Turn any text (an artist name, for example) into a usable folder name.
pub fn safe_name(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if INVALID_CHARS.contains(&c) || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_end_matches(['.', ' ']).trim().to_string();
    let limited: String = trimmed.chars().take(80).collect();
    match validate_name(&limited) {
        Ok(name) => name,
        Err(_) if limited.is_empty() => String::new(),
        Err(_) => format!("_{limited}"),
    }
}

/// Case-insensitive path comparison (Windows file systems ignore case).
pub fn same_path(a: &str, b: &str) -> bool {
    key(a) == key(b)
}

fn key(path: &str) -> String {
    path.replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Is `path` the folder `dir` itself or somewhere below it?
pub fn is_inside(path: &str, dir: &str) -> bool {
    let p = key(path);
    let d = key(dir);
    p == d || p.starts_with(&format!("{d}\\"))
}

/// Folder that holds a file.
pub fn parent_dir(path: &str) -> String {
    Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Last part of a path.
pub fn base_name(path: &str) -> String {
    path.replace('/', "\\")
        .trim_end_matches('\\')
        .rsplit('\\')
        .next()
        .unwrap_or_default()
        .to_string()
}

/// `C:\Music\A\B` relative to `C:\Music` is `A\B`; the root itself is "".
pub fn relative_to(root: &str, path: &str) -> String {
    let normalized = path.replace('/', "\\");
    let root_key = key(root);
    let path_key = key(&normalized);
    if path_key == root_key {
        return String::new();
    }
    if path_key.starts_with(&format!("{root_key}\\")) {
        let skip = root.replace('/', "\\").trim_end_matches('\\').chars().count() + 1;
        return normalized
            .chars()
            .skip(skip)
            .collect::<String>()
            .trim_end_matches('\\')
            .to_string();
    }
    normalized
}

/// Every folder below `root` (not the root itself), as full paths.
pub fn list_dirs(root: &str) -> Vec<String> {
    let root_path = PathBuf::from(root);
    if !root_path.is_dir() {
        return Vec::new();
    }
    walkdir::WalkDir::new(&root_path)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            // Hidden / system folders (".git", "$RECYCLE.BIN") are not music.
            let name = e.file_name().to_string_lossy();
            e.depth() == 0 || (!name.starts_with('.') && !name.starts_with('$'))
        })
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.path().to_string_lossy().to_string())
        .collect()
}

/// A free file name inside `dir`: `song.mp3`, `song (2).mp3`, ...
pub fn unique_path(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.to_string());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for n in 2..10_000 {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem} ({}){ext}", std::process::id()))
}

/// Make a new folder inside `parent`.
pub fn create_folder(parent: &str, name: &str) -> Result<String, String> {
    let name = validate_name(name)?;
    let parent_path = Path::new(parent);
    if !parent_path.is_dir() {
        return Err("상위 폴더를 찾을 수 없어요.".into());
    }
    let target = parent_path.join(&name);
    if target.exists() {
        return Err(format!("'{name}' 폴더가 이미 있어요."));
    }
    std::fs::create_dir(&target).map_err(|e| format!("폴더를 만들지 못했어요: {e}"))?;
    Ok(target.to_string_lossy().to_string())
}

/// Rename a folder. Returns the new full path.
pub fn rename_folder(path: &str, new_name: &str) -> Result<String, String> {
    let name = validate_name(new_name)?;
    let source = Path::new(path);
    if !source.is_dir() {
        return Err("폴더를 찾을 수 없어요.".into());
    }
    let parent = source.parent().ok_or("최상위 폴더는 이름을 바꿀 수 없어요.")?;
    let target = parent.join(&name);
    let target_text = target.to_string_lossy().to_string();
    if target_text == path {
        return Ok(target_text);
    }
    // Changing only the case of the name is fine; anything else must be free.
    if target.exists() && !same_path(&target_text, path) {
        return Err(format!("'{name}' 폴더가 이미 있어요."));
    }
    std::fs::rename(source, &target).map_err(|e| format!("이름을 바꾸지 못했어요: {e}"))?;
    Ok(target_text)
}

/// Move one file into `target_dir`, keeping its name (or a free variant).
pub fn move_file(path: &str, target_dir: &str) -> Result<String, String> {
    let source = Path::new(path);
    let file_name = source
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or("파일 이름이 없어요.")?;
    let dir = Path::new(target_dir);
    if !dir.is_dir() {
        return Err("옮길 폴더를 찾을 수 없어요.".into());
    }
    let target = unique_path(dir, &file_name);
    if std::fs::rename(source, &target).is_err() {
        // Different drive: copy, then remove the original.
        std::fs::copy(source, &target).map_err(|e| e.to_string())?;
        if let Err(e) = std::fs::remove_file(source) {
            let _ = std::fs::remove_file(&target);
            return Err(e.to_string());
        }
    }
    Ok(target.to_string_lossy().to_string())
}

/// Move songs into `target_dir`. Songs already there are skipped.
pub fn move_files(paths: &[String], target_dir: &str) -> MoveReport {
    let mut report = MoveReport::default();
    for path in paths {
        if same_path(&parent_dir(path), target_dir) {
            report.skipped += 1;
            continue;
        }
        match move_file(path, target_dir) {
            Ok(new_path) => report.moved.push((path.clone(), new_path)),
            Err(e) => report.failed.push((path.clone(), e)),
        }
    }
    report
}

/// What happened when files were dropped into the app.
#[derive(Debug, Default)]
pub struct ImportReport {
    pub copied: Vec<String>,
    /// Not songs (pictures, documents...).
    pub skipped: usize,
    pub failed: Vec<(String, String)>,
}

fn is_song_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| crate::library::AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Copy songs dropped from Explorer into `target_dir`. A dropped folder
/// comes in as a folder of the same name, with its songs. The originals stay
/// where they are.
pub fn import_files(dropped: &[PathBuf], target_dir: &str) -> ImportReport {
    let mut report = ImportReport::default();
    let target = Path::new(target_dir);
    if !target.is_dir() {
        report
            .failed
            .push((target_dir.to_string(), "넣을 폴더를 찾을 수 없어요.".into()));
        return report;
    }
    for source in dropped {
        if source.is_dir() {
            // Don't copy a folder into itself.
            let source_text = source.to_string_lossy().to_string();
            if is_inside(target_dir, &source_text) {
                report
                    .failed
                    .push((source_text, "폴더를 자기 안으로 복사할 수는 없어요.".into()));
                continue;
            }
            let songs: Vec<PathBuf> = walkdir::WalkDir::new(source)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file() && is_song_file(e.path()))
                .map(|e| e.path().to_path_buf())
                .collect();
            if songs.is_empty() {
                report.skipped += 1;
                continue;
            }
            let name = source
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "가져온 곡".into());
            let folder = unique_path(target, &name);
            if let Err(e) = std::fs::create_dir_all(&folder) {
                report.failed.push((source_text, e.to_string()));
                continue;
            }
            for song in songs {
                let relative = song.strip_prefix(source).unwrap_or(&song);
                let dir = relative
                    .parent()
                    .map(|p| folder.join(p))
                    .unwrap_or_else(|| folder.clone());
                copy_one(&song, &dir, &mut report);
            }
        } else if is_song_file(source) {
            copy_one(source, target, &mut report);
        } else {
            report.skipped += 1;
        }
    }
    report
}

fn copy_one(source: &Path, dir: &Path, report: &mut ImportReport) {
    let source_text = source.to_string_lossy().to_string();
    let Some(file_name) = source.file_name().map(|n| n.to_string_lossy().to_string()) else {
        report.failed.push((source_text, "파일 이름이 없어요.".into()));
        return;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        report.failed.push((source_text, e.to_string()));
        return;
    }
    // Already in this folder (dropped from the music folder itself).
    if same_path(&parent_dir(&source_text), &dir.to_string_lossy()) {
        report.skipped += 1;
        return;
    }
    let target = unique_path(dir, &file_name);
    match std::fs::copy(source, &target) {
        Ok(_) => report.copied.push(target.to_string_lossy().to_string()),
        Err(e) => report.failed.push((source_text, e.to_string())),
    }
}

/// What a folder holds, below every level.
#[derive(Debug, Default)]
pub struct FolderContents {
    pub audio: Vec<String>,
    pub other: Vec<String>,
    /// Sub folders, deepest first (safe order to remove them).
    pub dirs: Vec<String>,
}

pub fn contents(path: &str) -> FolderContents {
    let mut result = FolderContents::default();
    for entry in walkdir::WalkDir::new(path)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        let text = entry.path().to_string_lossy().to_string();
        if entry.file_type().is_dir() {
            result.dirs.push(text);
        } else if library::is_audio(entry.path()) {
            result.audio.push(text);
        } else {
            result.other.push(text);
        }
    }
    result
        .dirs
        .sort_by_key(|d| std::cmp::Reverse(Path::new(d).components().count()));
    result
}

/// Rename a song file. `new_stem` is the name without the extension; the
/// extension is kept. Returns the new path.
pub fn rename_file(path: &str, new_stem: &str) -> Result<String, String> {
    let stem = validate_name(new_stem)?;
    let file = Path::new(path);
    if !file.is_file() {
        return Err("파일을 찾을 수 없어요.".into());
    }
    let dir = file.parent().ok_or("파일을 찾을 수 없어요.")?;
    let name = match file.extension() {
        Some(ext) => format!("{stem}.{}", ext.to_string_lossy()),
        None => stem,
    };
    let target = dir.join(&name);
    let same_file = same_path(&target.to_string_lossy(), path);
    if target.exists() && !same_file {
        return Err(format!("'{name}' 파일이 이미 있어요."));
    }
    if same_file && target.file_name() == file.file_name() {
        return Ok(path.to_string());
    }
    std::fs::rename(file, &target).map_err(|e| format!("이름을 바꾸지 못했어요: {e}"))?;
    Ok(target.to_string_lossy().to_string())
}

/// Send songs to the Recycle Bin. Returns (sent, failed with the reason).
pub fn trash_files(paths: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let mut sent = Vec::new();
    let mut failed = Vec::new();
    for path in paths {
        if !library::is_audio(Path::new(path)) {
            failed.push((path.clone(), "음악 파일이 아니에요.".to_string()));
            continue;
        }
        // A fresh thread sets up Windows' COM for itself, so the Recycle Bin
        // call never clashes with how the window's thread set it up.
        let owned = path.clone();
        let result = std::thread::spawn(move || trash::delete(&owned).map_err(|e| e.to_string()))
            .join()
            .unwrap_or_else(|_| Err("휴지통으로 보내지 못했어요.".to_string()));
        match result {
            Ok(()) => sent.push(path.clone()),
            Err(e) => failed.push((path.clone(), e)),
        }
    }
    (sent, failed)
}

/// Remove a folder. Its songs (also those in sub folders) move to the parent
/// folder first. A folder that holds any other file is not touched.
/// Returns the songs that were moved.
pub fn delete_folder(path: &str) -> Result<MoveReport, String> {
    let dir = Path::new(path);
    if !dir.is_dir() {
        return Err("폴더를 찾을 수 없어요.".into());
    }
    let parent = dir
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .ok_or("최상위 폴더는 지울 수 없어요.")?;
    let found = contents(path);
    if !found.other.is_empty() {
        return Err(format!(
            "안에 음악이 아닌 파일이 {}개 있어서 지우지 않았어요. 탐색기에서 확인해주세요.",
            found.other.len()
        ));
    }
    let report = move_files(&found.audio, &parent);
    if !report.failed.is_empty() {
        return Err(format!(
            "{}곡을 옮기지 못해 폴더를 남겨 뒀어요.",
            report.failed.len()
        ));
    }
    // Only empty folders are left: remove them one by one (never recursively,
    // so a file that appeared in the meantime is never lost).
    for sub in &found.dirs {
        std::fs::remove_dir(sub).map_err(|e| format!("폴더를 지우지 못했어요: {e}"))?;
    }
    std::fs::remove_dir(dir).map_err(|e| format!("폴더를 지우지 못했어요: {e}"))?;
    Ok(report)
}

/// Artist of a song: the tag, or the "Artist - Title" part of the file name.
pub fn artist_of(track: &Track) -> Option<String> {
    let tagged = track.artist.trim();
    if !tagged.is_empty() {
        // "A, B" or "A feat. B": the first artist decides the folder.
        let first = tagged
            .split([',', '/', '&'])
            .next()
            .unwrap_or(tagged)
            .split(" feat")
            .next()
            .unwrap_or(tagged)
            .trim();
        if !first.is_empty() {
            return Some(first.to_string());
        }
    }
    let stem = Path::new(&track.file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let (artist, title) = stem.split_once(" - ")?;
    let artist = artist.trim();
    if artist.is_empty() || title.trim().is_empty() {
        return None;
    }
    Some(artist.to_string())
}

/// Plan for "split by artist": (song path, artist folder name) for the songs
/// that sit directly in `folder`. Songs without an artist stay where they are.
pub fn plan_split_by_artist(folder: &str, tracks: &[Track]) -> Vec<(String, String)> {
    let folder_name = base_name(folder);
    tracks
        .iter()
        .filter(|t| same_path(&parent_dir(&t.path), folder))
        .filter_map(|t| {
            let artist = safe_name(&artist_of(t)?);
            // A song that already sits in its artist's folder stays put.
            if artist.is_empty() || artist.eq_ignore_ascii_case(&folder_name) {
                return None;
            }
            Some((t.path.clone(), artist))
        })
        .collect()
}

/// Carry out a split plan. Folders are created as needed (an existing
/// folder with the same name, in any case, is reused).
pub fn apply_split(folder: &str, plan: &[(String, String)]) -> MoveReport {
    let mut report = MoveReport::default();
    for (path, artist) in plan {
        let existing = std::fs::read_dir(folder).ok().and_then(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .map(|e| e.path().to_string_lossy().to_string())
                .find(|p| base_name(p).to_lowercase() == artist.to_lowercase())
        });
        let target = match existing {
            Some(dir) => dir,
            None => match create_folder(folder, artist) {
                Ok(dir) => dir,
                Err(e) => {
                    report.failed.push((path.clone(), e));
                    continue;
                }
            },
        };
        match move_file(path, &target) {
            Ok(new_path) => report.moved.push((path.clone(), new_path)),
            Err(e) => report.failed.push((path.clone(), e)),
        }
    }
    report
}

/// After a folder was renamed, fix a remembered path that pointed inside it.
pub fn remap(path: &str, old_dir: &str, new_dir: &str) -> String {
    if !is_inside(path, old_dir) {
        return path.to_string();
    }
    let old_len = old_dir.replace('/', "\\").trim_end_matches('\\').chars().count();
    let rest: String = path.chars().skip(old_len).collect();
    format!("{}{}", new_dir.trim_end_matches(['\\', '/']), rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muser-folders-{name}-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        std::fs::write(path, b"x").unwrap();
    }

    fn track(path: &Path, artist: &str) -> Track {
        Track {
            id: library::track_id(path),
            path: path.to_string_lossy().to_string(),
            file_name: path.file_name().unwrap().to_string_lossy().to_string(),
            title: String::new(),
            artist: artist.into(),
            album: String::new(),
            ext: "mp3".into(),
            size: 1,
            modified_at: 0,
        }
    }

    #[test]
    fn names_are_checked() {
        assert_eq!(validate_name("  드라이브 ").unwrap(), "드라이브");
        assert!(validate_name("").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name("what?").is_err());
        assert!(validate_name("con").is_err());
        assert!(validate_name("끝.").is_err());
        assert_eq!(safe_name("AC/DC"), "AC DC");
        assert_eq!(safe_name("  ...  "), "");
    }

    #[test]
    fn paths_compare_without_case() {
        assert!(is_inside("C:\\Music\\A\\b.mp3", "c:\\music\\a"));
        assert!(!is_inside("C:\\Music\\AB\\b.mp3", "C:\\Music\\A"));
        assert_eq!(relative_to("C:\\Music", "C:\\Music\\A\\B"), "A\\B");
        assert_eq!(relative_to("C:\\Music\\", "c:\\music"), "");
        assert_eq!(base_name("C:\\Music\\드라이브\\"), "드라이브");
        assert_eq!(
            remap("C:\\Music\\Old\\x.mp3", "C:\\Music\\Old", "C:\\Music\\New"),
            "C:\\Music\\New\\x.mp3"
        );
        assert_eq!(remap("C:\\Music\\Older\\x.mp3", "C:\\Music\\Old", "C:\\Music\\New"), "C:\\Music\\Older\\x.mp3");
    }

    #[test]
    fn folders_are_created_renamed_and_listed() {
        let root = temp_dir("create");
        let root_s = root.to_string_lossy().to_string();
        let made = create_folder(&root_s, "드라이브").unwrap();
        assert!(Path::new(&made).is_dir());
        assert!(create_folder(&root_s, "드라이브").is_err(), "duplicates are refused");
        create_folder(&made, "야간").unwrap();
        std::fs::create_dir(root.join(".hidden")).unwrap();
        let dirs = list_dirs(&root_s);
        assert_eq!(dirs.len(), 2, "{dirs:?}");

        let renamed = rename_folder(&made, "출근길").unwrap();
        assert!(Path::new(&renamed).join("야간").is_dir());
        assert!(!Path::new(&made).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn moving_keeps_both_files_when_names_clash() {
        let root = temp_dir("move");
        let a = root.join("a");
        let b = root.join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        touch(&a.join("song.mp3"));
        touch(&b.join("song.mp3"));
        touch(&b.join("other.mp3"));
        let report = move_files(
            &[
                a.join("song.mp3").to_string_lossy().to_string(),
                b.join("other.mp3").to_string_lossy().to_string(),
            ],
            &b.to_string_lossy(),
        );
        assert_eq!(report.moved.len(), 1);
        assert_eq!(report.skipped, 1);
        assert!(b.join("song (2).mp3").exists());
        assert!(b.join("song.mp3").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn deleting_a_folder_keeps_the_songs() {
        let root = temp_dir("delete");
        let folder = root.join("old");
        let inner = folder.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        touch(&folder.join("one.mp3"));
        touch(&inner.join("two.mp3"));
        let moved = delete_folder(&folder.to_string_lossy()).unwrap();
        assert_eq!(moved.moved.len(), 2);
        assert!(!folder.exists());
        assert!(root.join("one.mp3").exists());
        assert!(root.join("two.mp3").exists());

        let keep = root.join("keep");
        std::fs::create_dir(&keep).unwrap();
        touch(&keep.join("cover.jpg"));
        touch(&keep.join("three.mp3"));
        assert!(delete_folder(&keep.to_string_lossy()).is_err());
        assert!(keep.join("three.mp3").exists(), "nothing moves when refused");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn songs_are_renamed_but_keep_their_type() {
        let root = temp_dir("rename-file");
        let song = root.join("old.mp3");
        touch(&song);
        touch(&root.join("taken.mp3"));
        let new_path = rename_file(&song.to_string_lossy(), " 가수 - 제목 ").unwrap();
        assert!(new_path.ends_with("가수 - 제목.mp3"));
        assert!(!song.exists());
        assert!(rename_file(&new_path, "taken").is_err());
        assert!(rename_file(&new_path, "a/b").is_err());
        assert_eq!(rename_file(&new_path, "가수 - 제목").unwrap(), new_path);
    }

    #[test]
    fn songs_are_split_by_artist() {
        let root = temp_dir("split");
        let root_s = root.to_string_lossy().to_string();
        let tagged = root.join("x.mp3");
        let named = root.join("IU - 밤편지.mp3");
        let unknown = root.join("무제.mp3");
        let feat = root.join("y.mp3");
        for p in [&tagged, &named, &unknown, &feat] {
            touch(p);
        }
        std::fs::create_dir(root.join("iu")).unwrap();
        let tracks = vec![
            track(&tagged, "SPYAIR"),
            track(&named, ""),
            track(&unknown, ""),
            track(&feat, "Zion.T feat. Crush"),
        ];
        let plan = plan_split_by_artist(&root_s, &tracks);
        assert_eq!(plan.len(), 3, "{plan:?}");
        let report = apply_split(&root_s, &plan);
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert!(root.join("SPYAIR").join("x.mp3").exists());
        assert!(root.join("iu").join("IU - 밤편지.mp3").exists(), "existing folder reused");
        assert!(root.join("Zion.T").join("y.mp3").exists());
        assert!(unknown.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn dropped_songs_and_folders_are_copied_in() {
        let outside = temp_dir("drop-src");
        let library = temp_dir("drop-lib");
        let song = outside.join("a.mp3");
        touch(&song);
        let note = outside.join("readme.txt");
        touch(&note);
        let album = outside.join("Album");
        std::fs::create_dir_all(album.join("CD2")).unwrap();
        touch(&album.join("1.mp3"));
        touch(&album.join("CD2").join("2.flac"));
        touch(&album.join("cover.jpg"));
        // Same name already in the library: a free name is used.
        touch(&library.join("a.mp3"));

        let report = import_files(&[song.clone(), note, album], &library.to_string_lossy());
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.copied.len(), 3);
        assert!(library.join("a (2).mp3").exists());
        assert!(library.join("Album").join("1.mp3").exists());
        assert!(library.join("Album").join("CD2").join("2.flac").exists());
        assert!(!library.join("Album").join("cover.jpg").exists());
        // The originals stay.
        assert!(song.exists());
        std::fs::remove_dir_all(&outside).unwrap();
        std::fs::remove_dir_all(&library).unwrap();
    }
}
