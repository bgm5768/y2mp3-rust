//! Library maintenance: write tags, rename / move files, sort out duplicates.
//!
//! Everything the assistant plans for the music folder is applied here.

use std::path::{Path, PathBuf};

use crate::providers::FilePlan;

/// Folder the files that duplicate another one are moved into.
pub const DUPLICATE_FOLDER: &str = "_중복";

/// What happened to one planned file.
#[derive(Debug, Clone)]
pub struct ApplyResult {
    /// Name of the file (or its title).
    pub label: String,
    /// The file it ended up as.
    pub target: Option<PathBuf>,
    /// The file is a duplicate and was moved into the duplicate folder.
    pub duplicate: bool,
    pub error: Option<String>,
}

/// Apply a clean-up plan: write the tags, rename, move and sort out duplicates.
pub fn apply_plan(ffmpeg: &Path, root: &Path, plans: &[FilePlan]) -> Vec<ApplyResult> {
    let mut results = Vec::with_capacity(plans.len());

    for plan in plans {
        let source = PathBuf::from(&plan.path);
        if !source.exists() {
            results.push(ApplyResult {
                label: plan.file_name(),
                target: None,
                duplicate: false,
                error: Some("파일을 찾을 수 없습니다.".into()),
            });
            continue;
        }

        // 1) Tags.
        let tag_error = write_tags(ffmpeg, &source, &plan.tags()).err();

        // 2) Duplicates are moved aside, never deleted.
        if !plan.duplicate_of.trim().is_empty() {
            let folder = source
                .parent()
                .unwrap_or(root)
                .join(DUPLICATE_FOLDER);
            let name = source
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("track.mp3")
                .to_string();
            match move_file(&source, &folder, &name) {
                Ok(target) => results.push(ApplyResult {
                    label: plan.file_name(),
                    target: Some(target),
                    duplicate: true,
                    error: tag_error,
                }),
                Err(e) => results.push(ApplyResult {
                    label: plan.file_name(),
                    target: None,
                    duplicate: true,
                    error: Some(e),
                }),
            }
            continue;
        }

        // 3) Rename + folder.
        let extension = source
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("mp3")
            .to_string();
        let mut file_name = plan.file_name();
        if !file_name.to_lowercase().ends_with(&format!(".{extension}").to_lowercase()) {
            file_name = format!("{file_name}.{extension}");
        }
        let folder = if plan.folder.trim().is_empty() {
            source.parent().unwrap_or(root).to_path_buf()
        } else {
            root.join(plan.folder.trim())
        };

        match move_file(&source, &folder, &file_name) {
            Ok(target) => results.push(ApplyResult {
                label: plan.file_name(),
                target: Some(target),
                duplicate: false,
                error: tag_error,
            }),
            Err(e) => results.push(ApplyResult {
                label: plan.file_name(),
                target: None,
                duplicate: false,
                error: Some(e),
            }),
        }
    }

    results
}

/// Write the tags of a plan into the file (without re-encoding it).
pub fn write_tags(
    ffmpeg: &Path,
    path: &Path,
    tags: &[(&'static str, String)],
) -> Result<(), String> {
    if tags.is_empty() {
        return Ok(());
    }
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp3")
        .to_string();
    // The temporary file keeps the original extension so ffmpeg knows the
    // output format.
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("track")
        .to_string();
    let temp = path.with_file_name(format!("{file_name}.tagging.{extension}"));

    let mut args: Vec<String> = vec![
        "-y".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        path.to_string_lossy().to_string(),
        "-c".into(),
        "copy".into(),
        "-id3v2_version".into(),
        "3".into(),
    ];
    for (key, value) in tags {
        args.push("-metadata".into());
        args.push(format!("{key}={value}"));
    }
    args.push(temp.to_string_lossy().to_string());

    let borrowed: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let Some((success, _, error)) = crate::converter::run_with_timeout(
        ffmpeg,
        &borrowed,
        std::time::Duration::from_secs(120),
    ) else {
        let _ = std::fs::remove_file(&temp);
        return Err("ffmpeg 이 응답하지 않아 태그를 쓰지 못했습니다.".into());
    };

    if !success {
        let _ = std::fs::remove_file(&temp);
        return Err(format!(
            "태그를 쓰지 못했습니다: {}",
            error.lines().last().unwrap_or("알 수 없는 오류")
        ));
    }
    if !temp.exists() {
        return Err("태그를 쓴 파일이 만들어지지 않았습니다.".into());
    }

    // Replace the original with the tagged copy.
    std::fs::rename(&temp, path).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        format!("원본 파일을 교체하지 못했습니다: {e}")
    })
}

/// Move (and rename) a file into `folder` with the given file name.
pub fn move_file(from: &Path, folder: &Path, file_name: &str) -> Result<PathBuf, String> {
    let target_dir = if folder.as_os_str().is_empty() {
        from.parent().unwrap_or(Path::new(".")).to_path_buf()
    } else {
        folder.to_path_buf()
    };
    std::fs::create_dir_all(&target_dir).map_err(|e| format!("폴더를 만들 수 없습니다: {e}"))?;

    let mut target = target_dir.join(file_name);
    if target == from {
        return Ok(target);
    }
    // Never overwrite an existing file.
    if target.exists() {
        let stem = target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("track")
            .to_string();
        let extension = target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("mp3")
            .to_string();
        for index in 2..500 {
            let candidate = target_dir.join(format!("{stem} ({index}).{extension}"));
            if !candidate.exists() {
                target = candidate;
                break;
            }
        }
    }

    std::fs::rename(from, &target).map_err(|e| format!("파일을 옮기지 못했습니다: {e}"))?;
    Ok(target)
}

/// Group files that look like the same song.
///
/// The key is the normalized title (and artist when it is known).
pub fn find_duplicates(files: &[(String, String)]) -> Vec<(String, Vec<String>)> {
    let mut groups: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for (path, title) in files {
        let key = normalize(title);
        if key.is_empty() {
            continue;
        }
        groups.entry(key).or_default().push(path.clone());
    }
    groups
        .into_iter()
        .filter(|(_, paths)| paths.len() > 1)
        .map(|(key, paths)| (key, paths))
        .collect()
}

/// Lower case letters and digits only — used to compare song titles.
pub fn normalize(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_titles() {
        assert_eq!(normalize("IU - 밤편지"), normalize("iu 밤편지"));
        assert_eq!(normalize("Meet Her At The Love Parade"), "meetherattheloveparade");
    }

    #[test]
    fn groups_duplicates() {
        let files = vec![
            ("C:/m/a.mp3".to_string(), "IU - 밤편지".to_string()),
            ("C:/m/b.mp3".to_string(), "iu 밤편지".to_string()),
            ("C:/m/c.mp3".to_string(), "다른 곡".to_string()),
        ];
        let groups = find_duplicates(&files);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].1.len(), 2);
    }

    #[test]
    fn moves_and_renames_files() {
        let dir = std::env::temp_dir().join("y2mp3-library-ops-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("original.mp3");
        std::fs::write(&source, b"test").unwrap();

        let target_dir = dir.join("J-POP").join("아이유");
        let target = move_file(&source, &target_dir, "아이유 - 밤편지.mp3").unwrap();
        assert!(target.exists());
        assert!(!source.exists());
        assert_eq!(target.file_name().unwrap(), "아이유 - 밤편지.mp3");

        // A second move must not overwrite the existing file.
        std::fs::write(&source, b"test2").unwrap();
        let target2 = move_file(&source, &target_dir, "아이유 - 밤편지.mp3").unwrap();
        assert_ne!(target, target2);
        assert!(target2.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
