//! Recursive directory walk with the audio allowlist and the skip rules:
//! hidden entries, `.asd` sidecars, `Ableton Project Info` folders, and
//! symlinks are never listed.

use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::path::RelPath;

/// File extensions (lowercase) the scanner lists.
pub const AUDIO_EXTENSIONS: [&str; 8] = ["wav", "aif", "aiff", "flac", "mp3", "ogg", "m4a", "caf"];

/// Folder name Ableton creates next to project files; its contents are
/// previews and thumbnails, never samples.
pub const ABLETON_PROJECT_INFO: &str = "Ableton Project Info";

/// One audio file found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkedFile {
    /// Absolute path on disk.
    pub path: PathBuf,
    /// Path relative to the walked root (KTD13 form).
    pub rel_path: RelPath,
    pub size: u64,
    /// Modification time as Unix seconds.
    pub mtime: i64,
}

/// True when `name` (a file name) has an allowlisted audio extension,
/// compared case-insensitively. `.asd` sidecars are never audio.
pub fn is_audio_extension(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    AUDIO_EXTENSIONS.contains(&ext.as_str())
}

/// True when a single path segment must be skipped: hidden (leading dot)
/// or the Ableton project-info folder.
pub fn is_skipped_segment(segment: &str) -> bool {
    segment.starts_with('.') || segment == ABLETON_PROJECT_INFO
}

/// True when any segment of a relative path is skipped, or the file name is
/// not an allowlisted audio file.
pub fn is_listable_rel_path(rel: &RelPath) -> bool {
    !rel.as_str().split('/').any(is_skipped_segment) && is_audio_extension(rel.file_name())
}

/// Modification time of `md` as Unix seconds (0 when unavailable).
pub fn mtime_secs(md: &Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Walks every audio file under `root`. Fails only when `root` itself cannot
/// be read; unreadable subfolders are skipped.
pub fn walk(root: &Path) -> io::Result<Vec<WalkedFile>> {
    walk_under(root, root)
}

/// Walks the audio files under `dir`, which must be `root` or inside it;
/// relative paths are computed against `root`.
pub fn walk_under(root: &Path, dir: &Path) -> io::Result<Vec<WalkedFile>> {
    let prefix = if dir == root {
        String::new()
    } else {
        RelPath::relative_to(root, dir)
            .map(|r| r.as_str().to_string())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), prefix)];
    let mut first = true;
    while let Some((path, rel_prefix)) = stack.pop() {
        let entries = match std::fs::read_dir(&path) {
            Ok(e) => e,
            Err(e) if first => return Err(e),
            Err(_) => continue,
        };
        first = false;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if is_skipped_segment(name) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            // `file_type` does not follow links, so a symlink is neither a
            // dir nor a file here and is skipped.
            let rel = if rel_prefix.is_empty() {
                name.to_string()
            } else {
                format!("{rel_prefix}/{name}")
            };
            if ft.is_dir() {
                stack.push((entry.path(), rel));
            } else if ft.is_file() && is_audio_extension(name) {
                let Ok(md) = entry.metadata() else {
                    continue;
                };
                out.push(WalkedFile {
                    path: entry.path(),
                    rel_path: RelPath::new(&rel),
                    size: md.len(),
                    mtime: mtime_secs(&md),
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_allowlist_is_case_insensitive() {
        assert!(is_audio_extension("Kick.WAV"));
        assert!(is_audio_extension("a.b.aiff"));
        assert!(!is_audio_extension("kick.wav.asd"));
        assert!(!is_audio_extension("noext"));
        assert!(!is_audio_extension("notes.txt"));
    }

    #[test]
    fn skipped_segments() {
        assert!(is_skipped_segment(".DS_Store"));
        assert!(is_skipped_segment(ABLETON_PROJECT_INFO));
        assert!(!is_skipped_segment("Drums"));
        assert!(is_listable_rel_path(&RelPath::new("Drums/kick.wav")));
        assert!(!is_listable_rel_path(&RelPath::new(".Drums/kick.wav")));
        assert!(!is_listable_rel_path(&RelPath::new("Drums/kick.asd")));
    }
}
