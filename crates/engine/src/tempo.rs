//! The tempo of a sample: the owner's choice, else what its name, its folder,
//! or its length says. Assumes 4/4.

use std::ops::RangeInclusive;

/// The tempos, in BPM, that an owner's choice may have.
pub const CORRECTED_RANGE: RangeInclusive<f64> = 20.0..=500.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempoSource {
    /// The owner's choice.
    You,
    Name,
    Folder,
    Length,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tempo {
    pub bpm: f64,
    pub source: TempoSource,
    /// What the rules give without the owner's choice, and which one did.
    pub auto: Option<f64>,
    pub auto_source: Option<TempoSource>,
}

/// Tempos accepted next to "bpm".
const NAMED_RANGE: RangeInclusive<f64> = 40.0..=250.0;
/// Tempos accepted for a number on its own.
const LONE_RANGE: RangeInclusive<f64> = 60.0..=200.0;
const LENGTH_RANGE: RangeInclusive<f64> = 70.0..=180.0;
/// How long loops are, in bars.
const BARS: [f64; 6] = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0];
/// Seconds in a bar at 1 BPM.
const BAR: f64 = 4.0 * 60.0;

/// Anything can have the owner's choice. Without it, only loops have a tempo,
/// and what its name gives a tempo that makes it whole bars long, whatever it
/// was taken for. `rel_path` has forward slashes.
pub fn resolve(
    rel_path: &str,
    duration: Option<f64>,
    is_loop: bool,
    corrected: Option<f64>,
) -> Option<Tempo> {
    let duration = duration.filter(|d| d.is_finite() && *d > 0.0);
    let found = if is_loop {
        from_rules(rel_path, duration)
    } else {
        named_whole_bars(rel_path, duration)
    };
    let chosen = corrected
        .filter(|bpm| CORRECTED_RANGE.contains(bpm))
        .map(|bpm| (bpm, TempoSource::You));
    let (bpm, source) = chosen.or(found)?;
    Some(Tempo {
        bpm,
        source,
        auto: found.map(|(bpm, _)| bpm),
        auto_source: found.map(|(_, source)| source),
    })
}

/// A tempo as the app shows it: with one decimal, a half rounded up.
pub fn shown(bpm: f64) -> f64 {
    let tenths = (bpm * 10.0).round();
    // The product of a tempo just below a half can be exactly the half.
    let below = bpm.mul_add(10.0, 0.5 - tenths) < 0.0;
    (tenths - f64::from(below)) / 10.0
}

/// The first rule that applies.
fn from_rules(rel_path: &str, duration: Option<f64>) -> Option<(f64, TempoSource)> {
    let mut parts = rel_path.rsplit('/');
    let name = parts.next()?;
    if let Some(bpm) = given(name)
        .or_else(|| marked(name))
        .or_else(|| lone(name, duration?))
    {
        return Some((bpm, TempoSource::Name));
    }
    if let Some(bpm) = parts.find_map(marked) {
        return Some((bpm, TempoSource::Folder));
    }
    Some((from_length(duration?)?, TempoSource::Length))
}

/// The tempo next to "bpm" in the file name, if it gives whole bars.
fn named_whole_bars(rel_path: &str, duration: Option<f64>) -> Option<(f64, TempoSource)> {
    let duration = duration?;
    let name = rel_path.rsplit('/').next()?;
    let bpm = given(name).or_else(|| marked(name))?;
    is_whole_bars(duration * bpm / BAR).then_some((bpm, TempoSource::Name))
}

/// A number written in a name, and where.
struct Number {
    start: usize,
    end: usize,
    value: f64,
}

/// The numbers in `text`. Digits joined by dots stay together, so "92.5" is
/// one number and a version or date like "1.92.5" is none.
fn numbers(text: &str) -> Vec<Number> {
    let bytes = text.as_bytes();
    let digit = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
    let mut found = Vec::new();
    let mut start = 0;
    while start < bytes.len() {
        if !digit(start) {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while digit(end) || (bytes.get(end) == Some(&b'.') && digit(end + 1)) {
            end += 1;
        }
        if let Ok(value) = text[start..end].parse() {
            found.push(Number { start, end, value });
        }
        start = end;
    }
    found
}

/// The tempo that a dragged loop was given, from the end of its file name:
/// `[128 BPM].wav`, also after the endings that this app and others give a
/// copy, as in `[128 BPM] 2.wav`, `[128 BPM]-1.wav` or `[128 BPM] copy (3).wav`.
fn given(name: &str) -> Option<f64> {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let (marked, ending) = stem.rsplit_once(" BPM]")?;
    let is_copy = ending
        .to_ascii_lowercase()
        .replacen("copy", "", 1)
        .chars()
        .all(|c| c.is_ascii_digit() || " -_()".contains(c));
    if !is_copy {
        return None;
    }
    let (_, bpm) = marked.rsplit_once('[')?;
    let [Number {
        start: 0,
        end,
        value,
    }] = numbers(bpm)[..]
    else {
        return None;
    };
    (end == bpm.len() && NAMED_RANGE.contains(&value)).then_some(value)
}

/// The number next to the word "bpm", the one before it first.
fn marked(text: &str) -> Option<f64> {
    let numbers = numbers(text);
    let lower = text.to_ascii_lowercase();
    lower.match_indices("bpm").find_map(|(at, word)| {
        let (before, after) = (&text[..at], &text[at + word.len()..]);
        if before.ends_with(char::is_alphabetic) || after.starts_with(char::is_alphabetic) {
            return None;
        }
        const SEPARATORS: [char; 3] = [' ', '_', '-'];
        let end = before.strip_suffix(SEPARATORS).unwrap_or(before).len();
        let start = text.len() - after.strip_prefix(SEPARATORS).unwrap_or(after).len();
        let usable = |n: &&Number| NAMED_RANGE.contains(&n.value);
        let left = numbers.iter().find(|n| n.end == end).filter(usable);
        let right = || numbers.iter().find(|n| n.start == start).filter(usable);
        left.or_else(right).map(|n| n.value)
    })
}

/// The number on its own that makes the loop whole bars long, unless two
/// different ones do.
fn lone(name: &str, duration: f64) -> Option<f64> {
    let mut fitting = numbers(name)
        .into_iter()
        .filter(|n| {
            !name[..n.start].ends_with(char::is_alphanumeric)
                && !name[n.end..].starts_with(char::is_alphanumeric)
        })
        .map(|n| n.value)
        .filter(|bpm| LONE_RANGE.contains(bpm) && is_whole_bars(duration * bpm / BAR));
    let first = fitting.next()?;
    fitting.all(|bpm| bpm == first).then_some(first)
}

fn is_whole_bars(bars: f64) -> bool {
    BARS.iter().any(|whole| (bars / whole - 1.0).abs() <= 0.01)
}

/// Of the tempos that give whole bars, the one closest to 125 on a log scale.
fn from_length(duration: f64) -> Option<f64> {
    let distance = |bpm: &f64| (bpm / 125.0).ln().abs();
    BARS.iter()
        .map(|bars| bars * BAR / duration)
        .filter(|bpm| LENGTH_RANGE.contains(bpm))
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
}

#[cfg(test)]
mod tests {
    use super::TempoSource::{Folder, Length, Name, You};
    use super::*;

    fn auto(path: &str, duration: Option<f64>) -> Option<(f64, TempoSource)> {
        let tempo = resolve(path, duration, true, None)?;
        let automatic = (tempo.auto, tempo.auto_source);
        assert_eq!(automatic, (Some(tempo.bpm), Some(tempo.source)), "{path}");
        Some((tempo.bpm, tempo.source))
    }

    #[test]
    fn a_number_next_to_bpm_in_the_name_is_the_tempo() {
        for (path, bpm) in [
            ("a/Break 130bpm.wav", 130.0),
            ("a/bpm_130 x.wav", 130.0),
            ("a/Break_130_BPM.wav", 130.0),
            ("a/Break-130-Bpm-02.wav", 130.0),
            ("Loop130bpm.wav", 130.0),
            ("BPM130.wav", 130.0),
            ("x 92.5 BPM.wav", 92.5),
            ("bpm 92.5.wav", 92.5),
            ("Été ♯ 130 bpm é.wav", 130.0),
            ("2 bpm 130.wav", 130.0),
            ("40bpm.wav", 40.0),
            ("250bpm.wav", 250.0),
        ] {
            assert_eq!(auto(path, None), Some((bpm, Name)), "{path}");
        }
    }

    #[test]
    fn the_tempo_a_dragged_loop_was_given_counts_before_all_others() {
        for (path, bpm) in [
            ("Break 130bpm [128 BPM].wav", 128.0),
            ("Break 130bpm [92.55 BPM].wav", 92.55),
            ("Break 130bpm [128 BPM] 2.wav", 128.0),
            ("Break 130bpm [128 BPM]-1.wav", 128.0),
            ("Break 130bpm [128 BPM]_1.wav", 128.0),
            ("Break 130bpm [128 BPM] (1).wav", 128.0),
            ("Break 130bpm [128 BPM] copy.wav", 128.0),
            ("Break 130bpm [128 BPM] Copy 2.wav", 128.0),
            ("a 90 bpm/Break_130_BPM [128 BPM] 12.WAV", 128.0),
            // Dragged, and dragged again from where the DAW put it.
            ("Break 130bpm [128 BPM] [100 BPM].wav", 100.0),
            ("Break [128 BPM].wav", 128.0),
            // Not at the end, or not a tempo.
            ("[128 BPM] Break 130bpm.wav", 128.0),
            ("130bpm [128 BPM] x.wav", 130.0),
            ("130bpm [999 BPM].wav", 130.0),
            ("130bpm [BPM].wav", 130.0),
            ("130bpm 128 BPM].wav", 130.0),
        ] {
            assert_eq!(auto(path, Some(3.75)), Some((bpm, Name)), "{path}");
        }
        let chosen = resolve("x 130bpm [128 BPM].wav", None, true, Some(64.0)).unwrap();
        assert_eq!((chosen.bpm, chosen.auto), (64.0, Some(128.0)));
    }

    #[test]
    fn other_numbers_and_words_with_bpm_are_not_a_named_tempo() {
        for path in [
            "39bpm.wav",
            "251 bpm.wav",
            "1130bpm.wav",
            "0bpm.wav",
            "99999999999999999999999999bpm.wav",
            "130  bpm.wav",
            "130 _bpm.wav",
            "130bpms.wav",
            "130 xbpm.wav",
            "130 ébpm.wav",
            "1.130bpm.wav",
            "1.92.5bpm.wav",
            "bpm.wav",
            "",
        ] {
            assert_eq!(auto(path, None), None, "{path}");
        }
    }

    #[test]
    fn a_lone_number_counts_when_the_loop_is_whole_bars_long_at_it() {
        for (path, duration, bpm) in [
            ("Loop_128_Am.wav", 7.5, 128.0),
            ("Loop_128_Am.wav", 7.56, 128.0),
            ("Loop 92.5.wav", 240.0 / 92.5, 92.5),
            ("kick 120 90.wav", 8.0, 120.0),
            ("120 kick 120.wav", 8.0, 120.0),
            ("60.wav", 4.0, 60.0),
            ("200.wav", 1.2, 200.0),
        ] {
            assert_eq!(auto(path, Some(duration)), Some((bpm, Name)), "{path}");
        }
        for (path, duration) in [
            ("Loop_128_Am.wav", 6.1),
            ("Loop_128_Am.wav", 7.58),
            ("Loop_128_Am.wav", 7.6),
            ("x 80 160.wav", 6.0),
            ("TR120_x.wav", 8.0),
            ("C#120x.wav", 8.0),
            ("é120.wav", 8.0),
            ("0.120.wav", 8.0),
            ("128.5.wav", 240.0 / 127.0),
            ("1.120.3.wav", 8.0),
            ("59.wav", 240.0 / 59.0),
            ("201.wav", 240.0 / 201.0),
        ] {
            let source = auto(path, Some(duration)).map(|t| t.1);
            assert_ne!(source, Some(Name), "{path}");
        }
    }

    #[test]
    fn the_nearest_folder_with_a_tempo_counts_after_the_name() {
        let length = Some(4.0);
        for (path, expected) in [
            ("Loops 174 BPM/fill.wav", (174.0, Folder)),
            ("Loops 174 BPM/90bpm/fill.wav", (90.0, Folder)),
            ("Loops 174 BPM/Dry/fill.wav", (174.0, Folder)),
            ("Loops 174 BPM/fill 90 bpm.wav", (90.0, Name)),
            ("Loops 174 BPM/fill 60.wav", (60.0, Name)),
            // Only a number next to "bpm" counts in a folder name.
            ("Loops 60/fill.wav", (120.0, Length)),
        ] {
            assert_eq!(auto(path, length), Some(expected), "{path}");
        }
    }

    #[test]
    fn else_the_length_in_whole_bars_nearest_to_125_counts() {
        assert_eq!(auto("x.wav", Some(4.0)), Some((120.0, Length)));
        let (bpm, source) = auto("x.wav", Some(3.692)).unwrap();
        assert!((bpm - 130.0).abs() < 0.1 && source == Length, "{bpm}");
        // One bar or two would do; the nearer one on a log scale counts.
        for (duration, bars) in [(2.7, 1.0), (2.8, 2.0), (43.2, 16.0), (44.8, 32.0)] {
            let expected = (bars * BAR / duration, Length);
            assert_eq!(auto("x.wav", Some(duration)), Some(expected), "{duration}");
        }
        // One bar at 180 and at 181, 32 bars at 70 and at 69.
        for (duration, found) in [
            (BAR / 180.0, true),
            (BAR / 181.0, false),
            (32.0 * BAR / 70.0, true),
            (32.0 * BAR / 69.0, false),
        ] {
            let tempo = auto("x.wav", Some(duration));
            assert_eq!(tempo.is_some(), found, "{duration}");
        }
        assert_eq!(auto("x.wav", Some(0.1)), None);
        assert_eq!(auto("x.wav", Some(3600.0)), None);
    }

    #[test]
    fn an_unusable_length_gives_no_tempo_of_its_own() {
        for duration in [
            None,
            Some(f64::NAN),
            Some(0.0),
            Some(-4.0),
            Some(f64::INFINITY),
            Some(f64::NEG_INFINITY),
            Some(f64::MIN_POSITIVE),
        ] {
            assert_eq!(auto("Loop 120.wav", duration), None, "{duration:?}");
            let named = auto("Loop 120 bpm.wav", duration);
            assert_eq!(named, Some((120.0, Name)), "{duration:?}");
        }
    }

    #[test]
    fn the_owners_choice_wins_and_keeps_what_the_rules_give() {
        let tempo = |bpm, auto, auto_source| {
            Some(Tempo {
                bpm,
                source: You,
                auto,
                auto_source,
            })
        };
        let path = "x 130 bpm.wav";
        assert_eq!(
            resolve(path, None, true, Some(65.0)),
            tempo(65.0, Some(130.0), Some(Name))
        );
        assert_eq!(
            resolve("x.wav", None, true, Some(65.0)),
            tempo(65.0, None, None)
        );
        for bad in [f64::NAN, 0.0, -65.0, f64::INFINITY] {
            assert_eq!(resolve(path, None, true, Some(bad)).unwrap().bpm, 130.0);
        }
    }

    #[test]
    fn a_tempo_is_shown_with_one_decimal() {
        // Expected values from JavaScript's `toFixed(1)`.
        for (bpm, expected) in [
            (130.0, 130.0),
            (130.0043, 130.0),
            (129.96, 130.0),
            (129.94, 129.9),
            (92.5, 92.5),
            // Exactly a half, just below one, and just above one.
            (46.25, 46.3),
            (64.05, 64.0),
            (70.15, 70.2),
        ] {
            assert_eq!(shown(bpm), expected, "{bpm}");
        }
    }

    #[test]
    fn a_one_shot_has_a_chosen_tempo_or_one_in_its_name_that_gives_whole_bars() {
        let tempo = |path, duration, chosen| {
            resolve(path, duration, false, chosen).map(|t| (t.bpm, t.source, t.auto))
        };
        let two_bars = Some(2.0 * BAR / 130.0);
        assert_eq!(
            tempo("x.wav", Some(2.1), Some(70.0)),
            Some((70.0, You, None))
        );
        assert_eq!(
            tempo("x 130 bpm.wav", two_bars, None),
            Some((130.0, Name, Some(130.0)))
        );
        for (path, duration) in [
            ("x 130 bpm.wav", Some(4.0)),
            ("x 130 bpm.wav", None),
            ("x 130.wav", two_bars),
            ("130 bpm/x.wav", two_bars),
            ("x.wav", two_bars),
        ] {
            assert_eq!(tempo(path, duration, None), None, "{path} {duration:?}");
        }
    }
}
