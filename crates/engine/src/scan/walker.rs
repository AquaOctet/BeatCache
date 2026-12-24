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

/// What a walk found.
#[derive(Debug, Default)]
pub struct Walk {
    pub files: Vec<WalkedFile>,
    /// Folders and files that are there but could not be read. Nothing is
    /// known about what they hold.
    pub unreadable: Vec<Unreadable>,
}

/// A folder or file inside a root that could not be read.
#[derive(Debug)]
pub struct Unreadable {
    pub path: PathBuf,
    pub rel_path: RelPath,
    pub error: io::Error,
}

/// Whether an error means there is nothing at the path, rather than that it
/// could not be looked at.
pub fn is_absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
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
    walk_under(root, root, &[]).map(|w| w.files)
}

/// Walks the audio files under `dir`, which must be `root` or inside it;
/// relative paths are computed against `root`. `skipped` is left out. Fails
/// only when `dir` itself cannot be read.
pub fn walk_under(root: &Path, dir: &Path, skipped: &[RelPath]) -> io::Result<Walk> {
    let prefix = if dir == root {
        String::new()
    } else {
        RelPath::relative_to(root, dir)
            .map(|r| r.as_str().to_string())
            .unwrap_or_default()
    };
    let mut out = Walk::default();
    let mut stack = vec![(dir.to_path_buf(), prefix)];
    let mut first = true;
    while let Some((path, rel_prefix)) = stack.pop() {
        let entries = match std::fs::read_dir(&path) {
            Ok(e) => e,
            Err(e) if first => return Err(e),
            Err(error) => {
                out.skip(path, &rel_prefix, error);
                continue;
            }
        };
        first = false;
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                // The listing broke off, so any file may be missing from it.
                Err(error) => {
                    out.skip(path.clone(), &rel_prefix, error);
                    continue;
                }
            };
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if is_skipped_segment(name) {
                continue;
            }
            let rel = if rel_prefix.is_empty() {
                name.to_string()
            } else {
                format!("{rel_prefix}/{name}")
            };
            // `file_type` does not follow links, so a symlink is neither a
            // dir nor a file here and is skipped.
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(error) => {
                    out.skip(entry.path(), &rel, error);
                    continue;
                }
            };
            if ft.is_dir() {
                let key = RelPath::new(&rel);
                if !skipped.iter().any(|s| s.eq_ignore_case(&key)) {
                    stack.push((entry.path(), rel));
                }
            } else if ft.is_file() && is_audio_extension(name) {
                let md = match entry.metadata() {
                    Ok(md) => md,
                    Err(error) => {
                        out.skip(entry.path(), &rel, error);
                        continue;
                    }
                };
                out.files.push(WalkedFile {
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

impl Walk {
    /// The result for a folder or file that could not even be opened.
    pub(crate) fn failed(path: PathBuf, rel: &RelPath, error: io::Error) -> Self {
        let mut walk = Self::default();
        walk.skip(path, rel.as_str(), error);
        walk
    }

    /// Notes something that could not be read. What has disappeared since its
    /// folder was listed is simply not there.
    fn skip(&mut self, path: PathBuf, rel: &str, error: io::Error) {
        if !is_absent(&error) {
            self.unreadable.push(Unreadable {
                path,
                rel_path: RelPath::new(rel),
                error,
            });
        }
    }
}

/// Whether `dir` can be read and holds nothing but hidden entries.
pub fn looks_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| {
        entries.all(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().starts_with('.')))
    })
}

/// Whether every folder on the way to `rel`, and `rel` itself, is listed
/// under exactly this name. A case-insensitive disk opens a file under other
/// spellings too.
pub fn is_exact_spelling(root: &Path, rel: &RelPath) -> bool {
    let mut dir = root.to_path_buf();
    rel.as_str().split('/').all(|segment| {
        let listed = std::fs::read_dir(&dir).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|name| RelPath::new(name).as_str() == segment)
            })
        });
        dir.push(segment);
        listed
    })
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
