//! Sample identity (KTD6): file size plus BLAKE3 over the first 4 MB and the
//! last 64 KB of the file. Reading a bounded window keeps hashing a 50k-file
//! library cheap while still catching edits at either end of a file.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// Bytes hashed from the start of the file.
pub const HEAD_BYTES: u64 = 4 * 1024 * 1024;
/// Bytes hashed from the end of the file.
pub const TAIL_BYTES: u64 = 64 * 1024;

/// Content identity of a sample: its size and the BLAKE3 digest of its head
/// and tail windows. Two files with equal `ContentHash` are the same sample.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContentHash {
    /// File size in bytes; part of the identity, not just metadata.
    pub size: u64,
    /// BLAKE3 digest of the hashed windows.
    pub digest: [u8; 32],
}

impl ContentHash {
    /// Stable string form used as the unique `samples.content_hash` column:
    /// `<size>:<64 hex chars>`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.size, self.hex())
    }

    /// Lowercase hex of the digest.
    pub fn hex(&self) -> String {
        let mut s = String::with_capacity(64);
        for b in self.digest {
            use fmt::Write as _;
            let _ = write!(s, "{b:02x}");
        }
        s
    }

    /// Parses the `key()` form back; `None` if malformed.
    pub fn parse_key(key: &str) -> Option<Self> {
        let (size, hex) = key.split_once(':')?;
        let size = size.parse().ok()?;
        if hex.len() != 64 {
            return None;
        }
        let mut digest = [0u8; 32];
        for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
            let s = std::str::from_utf8(chunk).ok()?;
            digest[i] = u8::from_str_radix(s, 16).ok()?;
        }
        Some(Self { size, digest })
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContentHash({})", self.key())
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.key())
    }
}

/// Computes the content hash of the file at `path` without modifying it.
///
/// Files no larger than `HEAD_BYTES + TAIL_BYTES` are hashed in full; larger
/// files contribute their first `HEAD_BYTES` and last `TAIL_BYTES` only.
pub fn content_hash(path: &Path) -> io::Result<ContentHash> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut hasher = blake3::Hasher::new();

    if size <= HEAD_BYTES + TAIL_BYTES {
        io::copy(&mut file, &mut hasher)?;
    } else {
        io::copy(&mut (&mut file).take(HEAD_BYTES), &mut hasher)?;
        file.seek(SeekFrom::End(-(TAIL_BYTES as i64)))?;
        io::copy(&mut (&mut file).take(TAIL_BYTES), &mut hasher)?;
    }

    Ok(ContentHash {
        size,
        digest: *hasher.finalize().as_bytes(),
    })
}

/// Hashes in-memory bytes with the same window rule as [`content_hash`];
/// useful for tests and for callers that already hold the file contents.
pub fn content_hash_bytes(bytes: &[u8]) -> ContentHash {
    let size = bytes.len() as u64;
    let mut hasher = blake3::Hasher::new();
    if size <= HEAD_BYTES + TAIL_BYTES {
        hasher.update(bytes);
    } else {
        hasher.update(&bytes[..HEAD_BYTES as usize]);
        hasher.update(&bytes[bytes.len() - TAIL_BYTES as usize..]);
    }
    ContentHash {
        size,
        digest: *hasher.finalize().as_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_round_trips() {
        let h = content_hash_bytes(b"abc");
        assert_eq!(ContentHash::parse_key(&h.key()), Some(h));
        assert_eq!(ContentHash::parse_key("nope"), None);
    }

    #[test]
    fn bytes_and_file_agree() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.bin");
        std::fs::write(&p, b"hello world").unwrap();
        assert_eq!(
            content_hash(&p).unwrap(),
            content_hash_bytes(b"hello world")
        );
    }
}
