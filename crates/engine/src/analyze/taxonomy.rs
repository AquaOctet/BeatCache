//! The fixed category taxonomy (R8) and the keyword table that seeds it.
//!
//! **Loop versus one-shot is not a category.** Every sample carries both a
//! [`Category`] and the `is_loop` flag produced by the descriptors stage, so
//! a hi-hat loop is `HiHat` with `is_loop = true`. [`Category::Loop`] is the
//! category for loop content whose instrument is not identifiable (a full
//! drum break, a mixed musical phrase); such a sample is `Loop` with
//! `is_loop = true`. This keeps the R8 list intact while letting the loop
//! decision be measured separately (SC1's 95 percent loop threshold).
//!
//! Keywords are matched against whole tokens of a file or folder name, never
//! substrings, so `kicker` is not a kick and `chat` is not a hat.

use std::fmt;

/// One entry of the fixed taxonomy. The discriminant order is the class
/// index used by the softmax head and must not change once weights are
/// stored (see `train::Weights`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Kick,
    Snare,
    Clap,
    HiHat,
    Cymbal,
    Percussion,
    Bass,
    Lead,
    Pad,
    Chord,
    Vocal,
    Fx,
    Loop,
}

impl Category {
    /// Every category in class-index order.
    pub const ALL: [Category; 13] = [
        Category::Kick,
        Category::Snare,
        Category::Clap,
        Category::HiHat,
        Category::Cymbal,
        Category::Percussion,
        Category::Bass,
        Category::Lead,
        Category::Pad,
        Category::Chord,
        Category::Vocal,
        Category::Fx,
        Category::Loop,
    ];

    /// Number of classes the head predicts.
    pub const COUNT: usize = Self::ALL.len();

    /// The stable lowercase identifier stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Kick => "kick",
            Category::Snare => "snare",
            Category::Clap => "clap",
            Category::HiHat => "hi-hat",
            Category::Cymbal => "cymbal",
            Category::Percussion => "percussion",
            Category::Bass => "bass",
            Category::Lead => "lead",
            Category::Pad => "pad",
            Category::Chord => "chord",
            Category::Vocal => "vocal",
            Category::Fx => "fx",
            Category::Loop => "loop",
        }
    }

    /// The name shown in the app.
    pub fn display_name(self) -> &'static str {
        match self {
            Category::Kick => "Kick",
            Category::Snare => "Snare",
            Category::Clap => "Clap",
            Category::HiHat => "Hi-Hat",
            Category::Cymbal => "Cymbal",
            Category::Percussion => "Percussion",
            Category::Bass => "Bass",
            Category::Lead => "Lead",
            Category::Pad => "Pad",
            Category::Chord => "Chord",
            Category::Vocal => "Vocal",
            Category::Fx => "FX",
            Category::Loop => "Loop",
        }
    }

    /// Class index for the softmax head.
    pub fn index(self) -> usize {
        self as usize
    }

    /// Inverse of [`Category::index`].
    pub fn from_index(index: usize) -> Option<Category> {
        Self::ALL.get(index).copied()
    }

    /// Parses a stored identifier or display name, ignoring case and
    /// punctuation (`"hi-hat"`, `"HiHat"`, `"FX"` all parse).
    pub fn parse(text: &str) -> Option<Category> {
        let folded: String = text
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        Self::ALL.into_iter().find(|c| {
            c.as_str()
                .chars()
                .filter(|ch| *ch != '-')
                .eq(folded.chars())
        })
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// How much a keyword hit is trusted as a training label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SeedTier {
    /// A short or ambiguous abbreviation (`bd`, `sn`, `hh`, `808`).
    Weak,
    /// A full instrument word (`kick`, `snare`, `hihat`).
    Strong,
}

/// A keyword table entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keyword {
    pub token: &'static str,
    pub category: Category,
    pub tier: SeedTier,
}

const fn strong(token: &'static str, category: Category) -> Keyword {
    Keyword {
        token,
        category,
        tier: SeedTier::Strong,
    }
}

const fn weak(token: &'static str, category: Category) -> Keyword {
    Keyword {
        token,
        category,
        tier: SeedTier::Weak,
    }
}

/// Instrument keywords, matched against whole lowercase tokens.
pub const KEYWORDS: &[Keyword] = &[
    strong("kick", Category::Kick),
    strong("kicks", Category::Kick),
    strong("kik", Category::Kick),
    strong("kickdrum", Category::Kick),
    weak("bd", Category::Kick),
    weak("808", Category::Kick),
    strong("snare", Category::Snare),
    strong("snares", Category::Snare),
    strong("snr", Category::Snare),
    weak("sn", Category::Snare),
    weak("sd", Category::Snare),
    strong("clap", Category::Clap),
    strong("claps", Category::Clap),
    strong("handclap", Category::Clap),
    weak("clp", Category::Clap),
    strong("hihat", Category::HiHat),
    strong("hihats", Category::HiHat),
    strong("hat", Category::HiHat),
    strong("hats", Category::HiHat),
    strong("openhat", Category::HiHat),
    strong("closedhat", Category::HiHat),
    weak("hh", Category::HiHat),
    weak("ch", Category::HiHat),
    weak("oh", Category::HiHat),
    strong("cymbal", Category::Cymbal),
    strong("cymbals", Category::Cymbal),
    strong("crash", Category::Cymbal),
    strong("crashes", Category::Cymbal),
    strong("ride", Category::Cymbal),
    strong("rides", Category::Cymbal),
    strong("china", Category::Cymbal),
    strong("splash", Category::Cymbal),
    weak("cym", Category::Cymbal),
    strong("perc", Category::Percussion),
    strong("percs", Category::Percussion),
    strong("percussion", Category::Percussion),
    strong("conga", Category::Percussion),
    strong("congas", Category::Percussion),
    strong("bongo", Category::Percussion),
    strong("bongos", Category::Percussion),
    strong("shaker", Category::Percussion),
    strong("shakers", Category::Percussion),
    strong("tom", Category::Percussion),
    strong("toms", Category::Percussion),
    strong("rim", Category::Percussion),
    strong("rimshot", Category::Percussion),
    strong("tambourine", Category::Percussion),
    strong("cowbell", Category::Percussion),
    strong("woodblock", Category::Percussion),
    weak("prc", Category::Percussion),
    strong("bass", Category::Bass),
    strong("basses", Category::Bass),
    strong("sub", Category::Bass),
    strong("subs", Category::Bass),
    strong("subbass", Category::Bass),
    weak("bs", Category::Bass),
    strong("lead", Category::Lead),
    strong("leads", Category::Lead),
    strong("arp", Category::Lead),
    strong("arps", Category::Lead),
    strong("pluck", Category::Lead),
    strong("plucks", Category::Lead),
    weak("ld", Category::Lead),
    strong("pad", Category::Pad),
    strong("pads", Category::Pad),
    strong("drone", Category::Pad),
    strong("drones", Category::Pad),
    strong("texture", Category::Pad),
    strong("textures", Category::Pad),
    weak("pd", Category::Pad),
    strong("chord", Category::Chord),
    strong("chords", Category::Chord),
    strong("stab", Category::Chord),
    strong("stabs", Category::Chord),
    weak("chd", Category::Chord),
    strong("vocal", Category::Vocal),
    strong("vocals", Category::Vocal),
    strong("vox", Category::Vocal),
    strong("voice", Category::Vocal),
    strong("voices", Category::Vocal),
    strong("acapella", Category::Vocal),
    weak("vx", Category::Vocal),
    strong("fx", Category::Fx),
    strong("sfx", Category::Fx),
    strong("riser", Category::Fx),
    strong("risers", Category::Fx),
    strong("impact", Category::Fx),
    strong("impacts", Category::Fx),
    strong("sweep", Category::Fx),
    strong("sweeps", Category::Fx),
    strong("whoosh", Category::Fx),
    strong("noise", Category::Fx),
    strong("downlifter", Category::Fx),
    strong("uplifter", Category::Fx),
    strong("transition", Category::Fx),
    strong("effect", Category::Fx),
    strong("effects", Category::Fx),
];

/// Loop keywords. These only seed [`Category::Loop`] when no instrument
/// keyword is present anywhere in the path, because `kick_loop.wav` is a
/// kick whose loop-ness the descriptors already record.
pub const LOOP_KEYWORDS: &[Keyword] = &[
    strong("loop", Category::Loop),
    strong("loops", Category::Loop),
    strong("drumloop", Category::Loop),
    strong("drumloops", Category::Loop),
    strong("break", Category::Loop),
    strong("breaks", Category::Loop),
    strong("breakbeat", Category::Loop),
    strong("breakbeats", Category::Loop),
    strong("groove", Category::Loop),
    strong("grooves", Category::Loop),
];

/// Looks a single lowercase token up in the instrument table.
pub fn instrument_keyword(token: &str) -> Option<Keyword> {
    KEYWORDS.iter().copied().find(|k| k.token == token)
}

/// Looks a single lowercase token up in the loop table.
pub fn loop_keyword(token: &str) -> Option<Keyword> {
    LOOP_KEYWORDS.iter().copied().find(|k| k.token == token)
}

/// Splits a file or folder name into lowercase tokens: runs of letters and
/// runs of digits, broken at punctuation, at letter/digit boundaries, and
/// at camel-case transitions (`HardKick01` -> `hard`, `kick`, `01`).
pub fn tokenize(name: &str) -> Vec<String> {
    #[derive(PartialEq, Clone, Copy)]
    enum Kind {
        Letter,
        Digit,
        Other,
    }
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut previous = Kind::Other;
    let mut previous_lower = false;
    for ch in name.chars() {
        let kind = if ch.is_alphabetic() {
            Kind::Letter
        } else if ch.is_ascii_digit() {
            Kind::Digit
        } else {
            Kind::Other
        };
        let camel = kind == Kind::Letter && ch.is_uppercase() && previous_lower;
        let boundary = kind == Kind::Other || kind != previous || camel;
        if boundary && !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
        if kind != Kind::Other {
            current.extend(ch.to_lowercase());
        }
        previous = kind;
        previous_lower = ch.is_lowercase();
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizer_splits_case_digits_and_punctuation() {
        assert_eq!(tokenize("HardKick01"), ["hard", "kick", "01"]);
        assert_eq!(tokenize("808kick"), ["808", "kick"]);
        assert_eq!(
            tokenize("Hi-Hat_closed 2.wav"),
            ["hi", "hat", "closed", "2", "wav"]
        );
        assert_eq!(tokenize("HH"), ["hh"]);
        assert!(tokenize("__").is_empty());
    }

    #[test]
    fn every_keyword_is_lowercase_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for k in KEYWORDS.iter().chain(LOOP_KEYWORDS) {
            assert_eq!(k.token, k.token.to_lowercase());
            assert!(seen.insert(k.token), "duplicate keyword {}", k.token);
        }
    }

    #[test]
    fn indices_match_all_order() {
        for (i, c) in Category::ALL.iter().enumerate() {
            assert_eq!(c.index(), i);
        }
        assert_eq!(Category::COUNT, 13);
    }
}
