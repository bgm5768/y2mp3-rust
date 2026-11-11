//! Music library: scans the music folder and builds a directory tree.
//!
//! There is no playlist concept anymore - the folder structure is the source
//! of truth and is rendered as-is.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const AUDIO_EXTS: [&str; 7] = ["mp3", "m4a", "wav", "ogg", "opus", "aac", "flac"];

#[derive(Debug, Clone, Serialize, Deserialize)]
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
        let title = path
            .file_stem()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "제목 없음".into());

        tracks.push(Track {
            id: track_id(path),
            path: path.to_string_lossy().to_string(),
            file_name,
            title,
            artist: String::new(),
            album: String::new(),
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

    fn attach(
        parent: &mut FolderNode,
        index: &mut BTreeMap<String, FolderNode>,
        prefix: &str,
    ) {
        let keys: Vec<String> = index
            .keys()
            .filter(|k| {
                k.starts_with(prefix)
                    && k.len() > prefix.len()
                    && k[prefix.len()..].starts_with('\\')
                    && !k[prefix.len() + 1..].contains('\\')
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
    // The root folder is always expanded (its files are the top level).
    let expanded = depth == 0 || is_expanded(&node.path);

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
    node.tracks
        .iter()
        .filter(|track| query.is_empty() || matches_query(track, node, query))
        .for_each(|track| {
            rows.push(TreeRow::Track {
                depth: child_depth,
                track: track.clone(),
            });
        });

    for (child, matched) in node.children.iter().zip(children_match.iter()) {
        if !query.is_empty() && !*matched {
            continue;
        }
        flatten_node(child, child_depth, is_expanded, query, rows);
    }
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
