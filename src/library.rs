//! Music library: scans the music folder and builds a directory tree.
//!
//! There is no playlist concept anymore - the folder structure is the source
//! of truth and is rendered as-is.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use id3::TagLike;

use serde::{Deserialize, Serialize};

pub const AUDIO_EXTS: [&str; 7] = ["mp3", "m4a", "wav", "ogg", "opus", "aac", "flac"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub path: String,
    pub file_name: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub ext: String,
    pub size: u64,
    pub modified_at: u64,
}

impl Track {
    /// Duration is filled in by the player once metadata is read.
    pub fn duration_label(&self) -> String {
        String::new()
    }
}

#[derive(Debug, Clone, Default)]
pub struct FolderNode {
    pub name: String,
    pub path: String,
    pub tracks: Vec<Track>,
    pub children: Vec<FolderNode>,
}

impl FolderNode {
    pub fn count(&self) -> usize {
        self.tracks.len() + self.children.iter().map(|c| c.count()).sum::<usize>()
    }
}

/// A single row of the depth based directory listing.
#[derive(Debug, Clone)]
pub enum TreeRow {
    /// A folder row.
    Folder {
        depth: usize,
        path: String,
        name: String,
        count: usize,
        expanded: bool,
    },
    /// A file row.
    Track {
        depth: usize,
        track: Track,
    },
}

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn track_id(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

/// Scan a directory recursively and return the flat track list.
/// A cheap fingerprint of the music folder (folder count, song count,
/// newest change). It changes when files are added, removed, renamed or
/// moved outside the app, without reading any tags.
pub fn signature(root: &str) -> (usize, usize, u64) {
    let mut dirs = 0;
    let mut songs = 0;
    let mut newest = 0u64;
    let mut names = 0u64;
    for entry in walkdir::WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        let is_dir = entry.file_type().is_dir();
        if is_dir {
            dirs += 1;
        } else if entry.file_type().is_file() && is_audio(entry.path()) {
            songs += 1;
        } else {
            continue;
        }
        // Renames keep the count, so the names count too.
        for b in entry.path().to_string_lossy().bytes() {
            names = names.wrapping_mul(31).wrapping_add(b as u64);
        }
        if let Some(secs) = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
        {
            newest = newest.max(secs);
        }
    }
    (dirs, songs, newest ^ names)
}

pub fn scan(root: &str) -> Vec<Track> {
    let root_path = PathBuf::from(root);
    if !root_path.exists() {
        return Vec::new();
    }

    let mut tracks = Vec::new();
    for entry in walkdir::WalkDir::new(&root_path)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !is_audio(path) {
            continue;
        }
        let metadata = entry.metadata().ok();
        let size = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified_at = metadata
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut title = path
            .file_stem()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "제목 없음".into());
        let mut artist = String::new();
        let mut album = String::new();

        // Read embedded metadata (ID3 for mp3) when available.
        if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("mp3"))
            .unwrap_or(false)
        {
            if let Ok(tag) = id3::Tag::read_from_path(path) {
                if let Some(t) = tag.title() {
                    if !t.trim().is_empty() {
                        title = t.trim().to_string();
                    }
                }
                if let Some(a) = tag.artist() {
                    if !a.trim().is_empty() {
                        artist = a.trim().to_string();
                    }
                }
                if let Some(al) = tag.album() {
                    if !al.trim().is_empty() {
                        album = al.trim().to_string();
                    }
                }
            }
        }

        tracks.push(Track {
            id: track_id(path),
            path: path.to_string_lossy().to_string(),
            file_name,
            title,
            artist,
            album,
            ext: path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase(),
            size,
            modified_at,
        });
    }

    tracks.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| a.title.cmp(&b.title))
    });
    tracks
}

/// Build a directory tree from the flat track list.
pub fn build_tree(root: &str, tracks: &[Track]) -> FolderNode {
    build_tree_with_dirs(root, tracks, &[])
}

/// Same as [`build_tree`], but folders without songs (full paths in `dirs`)
/// are part of the tree too, so a new empty folder shows up right away.
pub fn build_tree_with_dirs(root: &str, tracks: &[Track], dirs: &[String]) -> FolderNode {
    let mut root_node = FolderNode {
        name: "전체 음악".into(),
        path: root.to_string(),
        tracks: Vec::new(),
        children: Vec::new(),
    };

    let root_norm = normalize(root);

    // path -> index inside the tree
    let mut index: BTreeMap<String, FolderNode> = BTreeMap::new();

    for track in tracks {
        let relative = relative_dir(&track.path, &root_norm);
        if relative.is_empty() {
            root_node.tracks.push(track.clone());
            continue;
        }

        let mut current_path = String::new();
        let mut parts = relative.split('\\').peekable();
        while let Some(part) = parts.next() {
            if part.is_empty() {
                continue;
            }
            current_path = if current_path.is_empty() {
                part.to_string()
            } else {
                format!("{current_path}\\{part}")
            };
            let is_leaf = parts.peek().is_none();
            let full = format!("{root_norm}\\{current_path}");

            if is_leaf {
                index
                    .entry(current_path.clone())
                    .or_insert_with(|| FolderNode {
                        name: part.to_string(),
                        path: full.clone(),
                        tracks: Vec::new(),
                        children: Vec::new(),
                    })
                    .tracks
                    .push(track.clone());
            } else {
                index.entry(current_path.clone()).or_insert_with(|| FolderNode {
                    name: part.to_string(),
                    path: full.clone(),
                    tracks: Vec::new(),
                    children: Vec::new(),
                });
            }
        }
    }

    for dir in dirs {
        // `relative_dir` takes a file path, so point at a file inside `dir`.
        let relative = relative_dir(&format!("{}\\_", dir.trim_end_matches('\\')), &root_norm);
        let mut current_path = String::new();
        for part in relative.split('\\').filter(|p| !p.is_empty()) {
            current_path = if current_path.is_empty() {
                part.to_string()
            } else {
                format!("{current_path}\\{part}")
            };
            let full = format!("{root_norm}\\{current_path}");
            index.entry(current_path.clone()).or_insert_with(|| FolderNode {
                name: part.to_string(),
                path: full,
                tracks: Vec::new(),
                children: Vec::new(),
            });
        }
    }

    fn attach(
        parent: &mut FolderNode,
        index: &mut BTreeMap<String, FolderNode>,
        prefix: &str,
    ) {
        // Direct children of `prefix`: what is left of the key after the
        // prefix must not contain a separator any more. (The root has an
        // empty prefix, so its children are the keys without a separator.)
        let keys: Vec<String> = index
            .keys()
            .filter(|key| {
                let rest = if prefix.is_empty() {
                    key.as_str()
                } else if key.starts_with(prefix) {
                    // The prefix already ends with the path separator.
                    &key[prefix.len()..]
                } else {
                    return false;
                };
                !rest.is_empty() && !rest.contains('\\')
            })
            .cloned()
            .collect();

        for key in keys {
            if let Some(mut node) = index.remove(&key) {
                let next_prefix = format!("{key}\\");
                attach(&mut node, index, &next_prefix);
                parent.children.push(node);
            }
        }
        parent.children.sort_by(|a, b| a.name.cmp(&b.name));
    }

    attach(&mut root_node, &mut index, "");
    root_node
}

fn normalize(path: &str) -> String {
    path.trim_end_matches('\\').to_string()
}
fn relative_dir(full_path: &str, root: &str) -> String {
    let lower = full_path.to_lowercase();
    let root_lower = root.to_lowercase();
    if !root_lower.is_empty() && lower.starts_with(&root_lower) {
        let rest = &full_path[root.len()..];
        let rest = rest.trim_start_matches('\\');
        let dir = match rest.rfind('\\') {
            Some(idx) => &rest[..idx],
            None => "",
        };
        return dir.to_string();
    }
    String::new()
}

/// Flatten the tree into a depth annotated row list.
///
/// `is_expanded` decides whether the children of a folder are included and
/// `query` (when not empty) hides folders that do not contain a match.
pub fn flatten_tree(
    root: &FolderNode,
    is_expanded: &dyn Fn(&str) -> bool,
    query: &str,
) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    flatten_node(root, 0, is_expanded, query, &mut rows);
    rows
}

fn flatten_node(
    node: &FolderNode,
    depth: usize,
    is_expanded: &dyn Fn(&str) -> bool,
    query: &str,
    rows: &mut Vec<TreeRow>,
) {
    let expanded = is_expanded(&node.path);

    let children_match: Vec<bool> = node
        .children
        .iter()
        .map(|child| subtree_matches(child, query))
        .collect();

    // Root folder row is only rendered when it has content to show.
    if depth > 0 || !node.tracks.is_empty() || children_match.iter().any(|m| *m) {
        rows.push(TreeRow::Folder {
            depth,
            path: node.path.clone(),
            name: node.name.clone(),
            count: node.count(),
            expanded,
        });
    }

    if !expanded {
        return;
    }

    let child_depth = depth + 1;

    // Folders come first so the directory structure is visible right away.
    for (child, matched) in node.children.iter().zip(children_match.iter()) {
        if !query.is_empty() && !*matched {
            continue;
        }
        flatten_node(child, child_depth, is_expanded, query, rows);
    }

    node.tracks
        .iter()
        .filter(|track| query.is_empty() || matches_query(track, node, query))
        .for_each(|track| {
            rows.push(TreeRow::Track {
                depth: child_depth,
                track: track.clone(),
            });
        });
}

/// Does the given track match the search query?
fn matches_query(track: &Track, node: &FolderNode, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    [track.title.as_str(), track.file_name.as_str(), node.name.as_str()]
        .iter()
        .any(|value| value.to_lowercase().contains(&query))
}

/// Does any track below this node match the query?
fn subtree_matches(node: &FolderNode, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if node.tracks.iter().any(|t| matches_query(t, node, query)) {
        return true;
    }
    node.children.iter().any(|child| subtree_matches(child, query))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_track(path: &str) -> Track {
        let file_name = Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        Track {
            id: track_id(Path::new(path)),
            path: path.to_string(),
            title: Path::new(path)
                .file_stem()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            file_name,
            artist: String::new(),
            album: String::new(),
            ext: "mp3".into(),
            size: 1,
            modified_at: 0,
        }
    }

    #[test]
    fn folders_are_attached_to_the_tree() {
        let root = "C:\\music";
        let tracks = vec![
            fake_track("C:\\music\\root.mp3"),
            fake_track("C:\\music\\JPOP\\song.mp3"),
            fake_track("C:\\music\\JPOP\\EDM\\club.mp3"),
        ];
        let tree = build_tree(root, &tracks);

        assert_eq!(tree.count(), 3, "every track must be reachable");
        assert_eq!(tree.children.len(), 1, "the JPOP folder is missing");
        assert_eq!(tree.children[0].name, "JPOP");
        assert_eq!(tree.children[0].children.len(), 1);
        assert_eq!(tree.children[0].children[0].name, "EDM");
        assert_eq!(tree.children[0].children[0].tracks.len(), 1);
    }

    #[test]
    fn empty_folders_are_part_of_the_tree() {
        let root = "C:\\music";
        let tracks = vec![fake_track("C:\\music\\JPOP\\song.mp3")];
        let dirs = vec![
            "C:\\music\\New".to_string(),
            "C:\\music\\JPOP\\Empty".to_string(),
        ];
        let tree = build_tree_with_dirs(root, &tracks, &dirs);
        let names: Vec<&str> = tree.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["JPOP", "New"]);
        assert_eq!(tree.children[0].children[0].name, "Empty");
        assert_eq!(tree.children[1].path, "C:\\music\\New");
        assert_eq!(tree.count(), 1);
    }

    #[test]
    fn folders_come_before_files_and_can_be_collapsed() {
        let root = "C:\\music";
        let tracks = vec![
            fake_track("C:\\music\\root.mp3"),
            fake_track("C:\\music\\JPOP\\song.mp3"),
        ];
        let tree = build_tree(root, &tracks);

        // Expanded: the folder row comes first, then its file.
        let rows = flatten_tree(
            &tree,
            &|path: &str| path.contains("JPOP") || path == root,
            "",
        );
        let names: Vec<String> = rows
            .iter()
            .map(|row| match row {
                TreeRow::Folder { name, .. } => format!("[F]{name}"),
                TreeRow::Track { track, .. } => format!("[T]{}", track.title),
            })
            .collect();
        assert_eq!(
            names,
            vec!["[F]전체 음악", "[F]JPOP", "[T]song", "[T]root"]
        );

        // Collapsed: only the folder row is left.
        let rows = flatten_tree(&tree, &|_| false, "");
        assert_eq!(rows.len(), 1);
        assert!(matches!(&rows[0], TreeRow::Folder { name, .. } if name == "전체 음악"));
    }
}

