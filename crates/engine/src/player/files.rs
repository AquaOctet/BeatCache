//! The files a drag carries when loops play at the project's tempo.
//!
//! They stay in one folder for good: some DAWs keep using a dragged file where
//! it lies. So nothing in there is ever changed, replaced or deleted.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;

use unicode_normalization::UnicodeNormalization;

use super::render::{Cancel, LongRender, Mode, Render, Renders, TempoChange};
use super::{PlayerError, Result};

const FOLDER: &str = "BeatCache Loops";

/// Loops rendered at the same time.
const WORKERS: usize = 4;

/// Bytes a WAV file can hold, with some room for its header.
const MAX_WAV_BYTES: u64 = u32::MAX as u64 - 1024;

/// Where rendered loops go: `BeatCache Loops` in the user's music folder.
/// `None` for a user without a home folder.
pub fn default_folder() -> Option<PathBuf> {
    let dirs = directories::UserDirs::new()?;
    let music = match dirs.audio_dir() {
        Some(dir) => dir.to_path_buf(),
        None => dirs.home_dir().join("Music"),
    };
    Some(music.join(FOLDER))
}

/// Renders each loop to a WAV file in `folder`, or finds the one that is there
/// already, and gives the paths in the same order. A loop that cannot be read
/// has its own error; when the folder is the problem, or the work was
/// cancelled, everything fails.
pub fn render_files(
    renders: &Renders,
    folder: &Path,
    loops: &[(PathBuf, TempoChange)],
    is_cancelled: Cancel<'_>,
) -> Result<Vec<Result<PathBuf>>> {
    if loops.is_empty() {
        return Ok(Vec::new());
    }
    create_folder(folder)?;
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let stop = || is_cancelled() || failed.load(Ordering::Relaxed);
    let done = Mutex::new(Vec::with_capacity(loops.len()));
    // One loop is worth keeping for the next drag; many would push out the one
    // that is playing.
    let keep = loops.len() == 1;
    let work = || {
        while !stop() {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some((path, change)) = loops.get(i) else {
                break;
            };
            let result = renders
                .get(path, change, keep, &stop)
                .and_then(|render| save(&render, path, change, folder, &stop));
            if matches!(result, Err(PlayerError::Files(_))) {
                failed.store(true, Ordering::Relaxed);
            }
            done.lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((i, result));
        }
    };
    thread::scope(|scope| {
        for _ in 0..WORKERS.min(loops.len()) {
            scope.spawn(work);
        }
    });
    if is_cancelled() {
        return Err(PlayerError::Cancelled);
    }
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = done
        .iter()
        .position(|(_, r)| matches!(r, Err(PlayerError::Files(_))))
    {
        return done.swap_remove(at).1.map(|_| Vec::new());
    }
    done.sort_by_key(|(i, _)| *i);
    Ok(done.into_iter().map(|(_, result)| result).collect())
}

/// Creates the folder, and the music folder it belongs in, which a small Linux
/// setup may not have. Nothing above that: it may be on an unplugged drive.
fn create_folder(folder: &Path) -> Result<()> {
    let create = |dir: &Path| match fs::create_dir(dir) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result,
    };
    let created = create(folder).or_else(|e| match folder.parent() {
        Some(music) if e.kind() == ErrorKind::NotFound => {
            create(music).and_then(|()| create(folder))
        }
        _ => Err(e),
    });
    created.map_err(|e| match folder.parent() {
        Some(music) if e.kind() == ErrorKind::NotFound => PlayerError::Files(format!(
            "the music folder {} does not exist",
            music.display()
        )),
        _ => cannot_write(folder, &e),
    })
}

fn cannot_write(folder: &Path, e: &io::Error) -> PlayerError {
    let folder = folder.display();
    PlayerError::Files(match e.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            format!("the disk is full, so nothing more fits in {folder}")
        }
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => {
            format!("no permission to write to {folder}")
        }
        _ => format!("could not write to {folder}: {e}"),
    })
}

/// A file that is not complete yet. Its hidden name goes away with it.
struct Unfinished(PathBuf);

impl Unfinished {
    fn create(folder: &Path) -> io::Result<(Self, File)> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        loop {
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            let path = folder.join(format!(".{}-{count}.part", std::process::id()));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn save(
    render: &Render,
    source: &Path,
    change: &TempoChange,
    folder: &Path,
    is_cancelled: Cancel<'_>,
) -> Result<PathBuf> {
    let failed = |e: io::Error| cannot_write(folder, &e);
    let (unfinished, file) = Unfinished::create(folder).map_err(failed)?;
    write_wav(file, render, change, folder, is_cancelled)?;
    place(&unfinished, folder, &file_name(source, change)).map_err(failed)
}

fn write_wav(
    file: File,
    render: &Render,
    change: &TempoChange,
    folder: &Path,
    is_cancelled: Cancel<'_>,
) -> Result<()> {
    let failed = |e: hound::Error| match e {
        hound::Error::IoError(e) => cannot_write(folder, &e),
        e => PlayerError::Files(format!("could not write to {}: {e}", folder.display())),
    };
    let (channels, sample_rate) = match render {
        Render::Whole(r) => (r.channels, r.sample_rate),
        Render::Long(l) => (l.channels, l.sample_rate),
    };
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut wav =
        hound::WavWriter::new(BufWriter::with_capacity(1 << 16, file), spec).map_err(failed)?;
    let mut write = |samples: &[f32]| samples.iter().try_for_each(|s| wav.write_sample(*s));
    match render {
        Render::Whole(rendered) => write(&rendered.samples).map_err(failed)?,
        Render::Long(long) => {
            let mut render = LongRender::open(long, change, &|| 0.0, is_cancelled)?;
            let frames = render.pass().frames.unwrap_or(0);
            if frames * u64::from(channels) * 4 > MAX_WAV_BYTES {
                return Err(PlayerError::TooLong);
            }
            while let Some(chunk) = render.next_chunk()? {
                if is_cancelled() {
                    return Err(PlayerError::Cancelled);
                }
                write(&chunk).map_err(failed)?;
            }
        }
    }
    wav.finalize().map_err(failed)
}

/// Gives a finished file its name, or the next free one with a number. Where a
/// file with the same content is found on the way, that one is used.
fn place(finished: &Unfinished, folder: &Path, name: &str) -> io::Result<PathBuf> {
    // One at a time: two loops of a drag can want the same name.
    static PLACING: Mutex<()> = Mutex::new(());
    let _placing = PLACING.lock().unwrap_or_else(|e| e.into_inner());
    let mut number = 1;
    loop {
        let path = folder.join(match number {
            1 => format!("{name}.wav"),
            n => format!("{name} {n}.wav"),
        });
        number += 1;
        match fs::symlink_metadata(&path) {
            Ok(md) if md.is_file() && is_same_file(&finished.0, &path) => return Ok(path),
            Ok(_) => continue,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // Unlike renaming, this never replaces a file.
        match fs::hard_link(&finished.0, &path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            // Disks without hard links, such as exFAT.
            Err(_) => return fs::rename(&finished.0, &path).map(|()| path),
        }
    }
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    let compare = || -> io::Result<bool> {
        let (a, b) = (File::open(a)?, File::open(b)?);
        if a.metadata()?.len() != b.metadata()?.len() {
            return Ok(false);
        }
        let (mut a, mut b) = (BufReader::new(a), BufReader::new(b));
        let (mut from_a, mut from_b) = ([0; 1 << 14], [0; 1 << 14]);
        loop {
            let count = a.read(&mut from_a)?;
            if count == 0 {
                return Ok(true);
            }
            b.read_exact(&mut from_b[..count])?;
            if from_a[..count] != from_b[..count] {
                return Ok(false);
            }
        }
    };
    compare().unwrap_or(false)
}

/// `Break 130bpm [128 BPM]`, or `Break 130bpm stretched [128 BPM]`, without anything that macOS, Linux or Windows
/// does not take in a file name.
fn file_name(source: &Path, change: &TempoChange) -> String {
    /// Bytes; a name may have 255, and more is added.
    const MOST: usize = 200;
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let mut name: String = stem
        .trim()
        .nfc()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    while name.len() > MOST {
        name.pop();
    }
    if name.starts_with('.') {
        name.replace_range(..1, "_");
    }
    let bpm = (change.project_bpm() * 100.0).round() / 100.0;
    let quantized = change.quantize().map_or(String::new(), |q| {
        let part = match q.percent() {
            100 => String::new(),
            percent => format!(" {percent}%"),
        };
        format!(" quantized {}{part}", q.line().name())
    });
    let how = match change.mode() {
        Mode::Original | Mode::Repitch => "",
        Mode::Stretch => " stretched",
    };
    format!("{}{quantized}{how} [{bpm} BPM]", name.trim_end())
        .trim_start()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::super::{Line, Quantize};
    use super::*;

    #[test]
    fn file_names_are_safe_everywhere() {
        let name = |source: &str, bpm| {
            file_name(
                Path::new(source),
                &TempoChange::repitch(130.0, bpm).unwrap(),
            )
        };
        assert_eq!(name("a/Break 130bpm.wav", 128.0), "Break 130bpm [128 BPM]");
        assert_eq!(name("Break.v2.aif", 92.55), "Break.v2 [92.55 BPM]");
        assert_eq!(name("x.wav", 128.0 + 1e-9), "x [128 BPM]");
        // To Windows, what comes before the backslash is a folder.
        let (source, safe) = match cfg!(windows) {
            true => ("c?\n<d>|.wav", "c___d__ [90 BPM]"),
            false => ("a:b\\c?\n<d>.wav", "a_b_c___d_ [90 BPM]"),
        };
        assert_eq!(name(source, 90.0), safe);
        let stretched = TempoChange::stretch(130.0, 128.0).unwrap();
        assert_eq!(
            file_name(Path::new("Break.wav"), &stretched),
            "Break stretched [128 BPM]"
        );
        let sixteenth = Quantize::new(Line::Sixteenth, 100).ok();
        let triplet = Quantize::new(Line::EighthTriplet, 50).ok();
        let own = TempoChange::original(174.0).unwrap().quantized(sixteenth);
        assert_eq!(
            file_name(Path::new("Break.wav"), &own),
            "Break quantized 1-16 [174 BPM]"
        );
        assert_eq!(
            file_name(Path::new("Break.wav"), &stretched.quantized(triplet)),
            "Break quantized 1-8T 50% stretched [128 BPM]"
        );
        // Never hidden.
        assert_eq!(name(".x.wav", 90.0), "_x [90 BPM]");
        assert_eq!(name(" .x.wav", 90.0), "_x [90 BPM]");
        assert_eq!(name("\u{a0} ..x .wav", 90.0), "_.x [90 BPM]");
        assert_eq!(name(" .wav", 90.0), "[90 BPM]");
        // Decomposed, as it can be on Linux.
        assert_eq!(name("e\u{301}.wav", 90.0), "\u{e9} [90 BPM]");
        let long = name(&"é".repeat(127), 128.0);
        assert!(long.len() < 230 && long.ends_with("é [128 BPM]"), "{long}");
    }

    #[test]
    fn the_folder_has_a_name_of_its_own() {
        // Without one the user may have made for their samples.
        let folder = default_folder().unwrap();
        assert_eq!(folder.file_name().unwrap(), "BeatCache Loops");
    }

    #[test]
    fn write_errors_are_plain() {
        let message = |kind: ErrorKind| {
            cannot_write(Path::new("/m/BeatCache Loops"), &kind.into()).to_string()
        };
        assert_eq!(
            message(ErrorKind::StorageFull),
            "the disk is full, so nothing more fits in /m/BeatCache Loops"
        );
        assert!(message(ErrorKind::PermissionDenied).starts_with("no permission"));
    }
}
