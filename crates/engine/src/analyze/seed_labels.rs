//! Seed labels from folder and filename hints (KTD4).
//!
//! A seed is a keyword hit on the relative path. Seeds feed the initial
//! training set only; they are never shown as a sample's category. The
//! category a producer sees always comes from the trained head (or from
//! their own correction).
//!
//! Precedence when several tokens hit: a strong keyword in the filename, then
//! a strong keyword in the nearest folder outwards, then a weak keyword in
//! the filename, then a weak keyword in a folder. Loop words (`loop`,
//! `break`) only apply when no instrument keyword is found anywhere, because
//! the loop flag is a separate descriptor (see `taxonomy`).

use super::taxonomy::{instrument_keyword, loop_keyword, tokenize, Category, Keyword};

pub use super::taxonomy::SeedTier;

/// Where a training label came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LabelSource {
    /// Keyword in the file name.
    Filename,
    /// Keyword in a parent folder name.
    Folder,
    /// A producer correction; outranks any seed.
    Correction,
}

/// A keyword-derived label for one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seed {
    pub category: Category,
    pub tier: SeedTier,
    pub source: LabelSource,
}

/// Training weight of a seed relative to a strong filename hit (1.0).
pub fn seed_weight(tier: SeedTier) -> f32 {
    match tier {
        SeedTier::Strong => 1.0,
        SeedTier::Weak => 0.5,
    }
}

/// Derives a seed label from a relative path (forward slashes), or `None`
/// when no keyword matches.
pub fn seed_label(rel_path: &str) -> Option<Seed> {
    let mut parts: Vec<&str> = rel_path.split('/').filter(|p| !p.is_empty()).collect();
    let file = parts.pop()?;
    let file_tokens = tokenize(strip_extension(file));
    // Nearest folder first.
    let folder_tokens: Vec<Vec<String>> = parts.iter().rev().map(|p| tokenize(p)).collect();

    let file_hit = best_hit(&file_tokens, instrument_keyword);
    let folder_hit = folder_tokens
        .iter()
        .find_map(|t| best_hit(t, instrument_keyword).map(|k| (k, t)))
        .map(|(k, _)| k);

    let pick = |k: Keyword, source: LabelSource| Seed {
        category: k.category,
        tier: k.tier,
        source,
    };
    match (file_hit, folder_hit) {
        (Some(f), _) if f.tier == SeedTier::Strong => return Some(pick(f, LabelSource::Filename)),
        (_, Some(d)) if d.tier == SeedTier::Strong => return Some(pick(d, LabelSource::Folder)),
        (Some(f), _) => return Some(pick(f, LabelSource::Filename)),
        (None, Some(d)) => return Some(pick(d, LabelSource::Folder)),
        (None, None) => {}
    }

    if let Some(k) = best_hit(&file_tokens, loop_keyword) {
        return Some(pick(k, LabelSource::Filename));
    }
    folder_tokens
        .iter()
        .find_map(|t| best_hit(t, loop_keyword))
        .map(|k| pick(k, LabelSource::Folder))
}

/// The first strong hit among `tokens`, else the first weak hit.
fn best_hit(tokens: &[String], lookup: fn(&str) -> Option<Keyword>) -> Option<Keyword> {
    let hits: Vec<Keyword> = tokens.iter().filter_map(|t| lookup(t)).collect();
    hits.iter()
        .copied()
        .find(|k| k.tier == SeedTier::Strong)
        .or_else(|| hits.first().copied())
}

/// Drops a short alphanumeric extension (`.wav`, `.aiff`, `.flac`).
fn strip_extension(file: &str) -> &str {
    match file.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => file,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strong_folder_beats_weak_filename() {
        let seed = seed_label("Bass/808_01.wav").unwrap();
        assert_eq!(seed.category, Category::Bass);
        assert_eq!(seed.source, LabelSource::Folder);
    }

    #[test]
    fn loop_words_only_apply_without_instrument_words() {
        assert_eq!(
            seed_label("Loops/kick_loop.wav").unwrap().category,
            Category::Kick
        );
        let seed = seed_label("Loops/drum_break_01.wav").unwrap();
        assert_eq!(seed.category, Category::Loop);
        assert_eq!(seed.source, LabelSource::Filename);
        let seed = seed_label("Loops/funky_120.wav").unwrap();
        assert_eq!(seed.category, Category::Loop);
        assert_eq!(seed.source, LabelSource::Folder);
    }

    #[test]
    fn extension_is_ignored() {
        assert!(seed_label("take.wav").is_none());
        assert_eq!(seed_label("take.fx").map(|s| s.category), None);
        assert_eq!(strip_extension("a.b.wav"), "a.b");
        assert_eq!(strip_extension(".hidden"), ".hidden");
    }
}
