//! Path normalization (KTD13): paths are stored as a root id plus a UTF-8
//! relative path with forward slashes, and compared case-insensitively and
//! regardless of Unicode form. Display forms keep the original case and, where
//! the filesystem needs it to open the file, the original Unicode form;
//! comparison keys are NFC and folded.

use std::fmt;
use std::path::{Component, Path};

use unicode_normalization::UnicodeNormalization;

/// The Unicode form a path is stored in. macOS opens a file under either form,
/// so paths are NFC there. Elsewhere a name is just its bytes: a decomposed
/// name (usual in packs zipped on a Mac) only opens if kept as it is on disk.
fn stored_form(s: &str) -> String {
    if cfg!(target_os = "macos") {
        s.nfc().collect()
    } else {
        s.to_string()
    }
}

/// A normalized path relative to a root: forward slashes, no leading slash or
/// drive letter, no `.` segments, NFC on macOS. Case is preserved.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RelPath(String);

impl RelPath {
    /// Normalizes any relative-path-like input. Windows separators become
    /// `/`, a leading drive letter (`C:`) or slash is dropped, `.` segments and
    /// empty segments are removed, and the result is NFC on macOS.
    pub fn new(input: &str) -> Self {
        let slashed = input.replace('\\', "/");
        let mut rest = slashed.as_str();
        // Drop a leading drive prefix like `C:`; the root owns the volume.
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            rest = &rest[2..];
        }
        let joined = rest
            .split('/')
            .filter(|seg| !seg.is_empty() && *seg != ".")
            .collect::<Vec<_>>()
            .join("/");
        Self(stored_form(&joined))
    }

    /// Builds the relative path of `full` under `root`, or `None` when `full`
    /// is not inside `root`. Both are compared after normalization so a
    /// root stored with a different case or Unicode form still matches.
    pub fn relative_to(root: &Path, full: &Path) -> Option<Self> {
        let root_key = normalize_absolute(root);
        let full_norm = normalize_absolute(full);
        let full_key = fold_key(&full_norm);
        let root_key = fold_key(&root_key);
        if full_key == root_key {
            return Some(Self(String::new()));
        }
        let prefix = format!("{root_key}/");
        if !full_key.starts_with(&prefix) {
            return None;
        }
        // Folding can change byte lengths (e.g. `İ` -> `i̇`), so take the
        // remainder from the un-folded string by segment count instead.
        let root_segments = root_key.split('/').count();
        let rel: Vec<&str> = full_norm.split('/').skip(root_segments).collect();
        Some(Self(rel.join("/")))
    }

    /// The display form, which also opens the file: forward slashes, original case.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The comparison key: the display form with case folded.
    pub fn key(&self) -> String {
        fold_key(&self.0)
    }

    /// True when the two paths are the same under KTD13 comparison rules.
    pub fn eq_ignore_case(&self, other: &RelPath) -> bool {
        self.key() == other.key()
    }

    /// The final segment (file name), or the whole path when it has no `/`.
    pub fn file_name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }
}

impl fmt::Debug for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RelPath({:?})", self.0)
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Folds a string for case-insensitive comparison: NFC then lowercase.
pub fn fold_key(s: &str) -> String {
    s.nfc().collect::<String>().to_lowercase()
}

/// Normalizes an absolute path (a root, or a file under one) to a forward
/// slash string (NFC on macOS) without a trailing slash. A Windows drive letter is
/// kept because roots own their volume; a UNC or verbatim prefix is kept as
/// its OS string.
pub fn normalize_absolute(path: &Path) -> String {
    let mut out = String::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push_str(&p.as_os_str().to_string_lossy()),
            Component::RootDir => {
                if out.is_empty() {
                    out.push('/');
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.ends_with('/') {
                    out.push('/');
                }
                out.push_str("..");
            }
            Component::Normal(seg) => {
                if !out.is_empty() && !out.ends_with('/') {
                    out.push('/');
                }
                out.push_str(&seg.to_string_lossy());
            }
        }
    }
    let stored = stored_form(&out.replace('\\', "/"));
    if stored.len() > 1 {
        stored.trim_end_matches('/').to_string()
    } else {
        stored
    }
}

/// Comparison key for an absolute path: [`normalize_absolute`] then folded.
pub fn absolute_key(path: &Path) -> String {
    fold_key(&normalize_absolute(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_drive_and_leading_slash() {
        assert_eq!(RelPath::new(r"C:\a\b.wav").as_str(), "a/b.wav");
        assert_eq!(RelPath::new("/a//./b.wav").as_str(), "a/b.wav");
        assert_eq!(RelPath::new("a/b/").as_str(), "a/b");
        assert_eq!(RelPath::new("b.wav").file_name(), "b.wav");
        assert_eq!(RelPath::new("a/b.wav").file_name(), "b.wav");
    }

    #[test]
    fn absolute_normalization() {
        assert_eq!(
            normalize_absolute(Path::new("/Samples/Drums/")),
            "/Samples/Drums"
        );
        assert_eq!(normalize_absolute(Path::new("/")), "/");
        assert_eq!(absolute_key(Path::new("/Samples/DRUMS")), "/samples/drums");
    }

    #[test]
    fn relative_to_root_is_case_insensitive() {
        let rel = RelPath::relative_to(
            Path::new("/samples/drums"),
            Path::new("/Samples/Drums/Kick.wav"),
        )
        .unwrap();
        assert_eq!(rel.as_str(), "Kick.wav");
        assert_eq!(
            RelPath::relative_to(Path::new("/s"), Path::new("/s"))
                .unwrap()
                .as_str(),
            ""
        );
    }
}
