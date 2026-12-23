//! SC1 evaluation command and label export.
//!
//! ```text
//! cargo run -p engine --bin evaluate -- --labels labels.csv [--db library.db]
//! cargo run -p engine --bin evaluate -- export-labels --out labels.csv [--db library.db]
//! ```
//!
//! The CSV has three columns, `path,category,is_loop`, one absolute path per
//! line (a header row is optional). Every path must be under a root of the
//! library and already categorized; unknown paths count as wrong. Categories
//! are scored on held-out predictions: each labeled sample is predicted by a
//! head trained without it, so in-app corrections cannot vouch for
//! themselves. Prints
//! per-category precision and recall, overall accuracy, loop accuracy, and a
//! PASS/FAIL line against the SC1 thresholds. Exit status: 0 on PASS, 1 on
//! FAIL, 2 on a usage or I/O error.
//!
//! `export-labels` writes every sample the owner corrected in the app (its
//! `corrected_category` and the analyzed loop flag) as such a CSV with
//! absolute paths, so in-app corrections become the SC1 labels without
//! hand-editing. Exit status: 0 on success, 2 on a usage or I/O error.

use std::path::PathBuf;
use std::process::ExitCode;

use engine::analyze::evaluate::{evaluate_library, export_labels, labels_to_csv, parse_labels_csv};
use engine::db::Library;

const USAGE: &str = "usage: evaluate --labels <labels.csv> [--db <library.db>]\n       \
                     evaluate export-labels --out <labels.csv> [--db <library.db>]";

enum Mode {
    Evaluate { labels: PathBuf },
    ExportLabels { out: PathBuf },
}

struct Args {
    mode: Mode,
    db: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut labels = None;
    let mut out = None;
    let mut db = None;
    let mut export = false;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("export-labels") if labels.is_none() && out.is_none() && !export => {
                export = true;
            }
            Some("--labels") => labels = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            Some("--out") => out = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            Some("--db") => db = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            Some("-h" | "--help") => return Err(USAGE.to_string()),
            _ => return Err(format!("unexpected argument {arg:?}\n{USAGE}")),
        }
    }
    let mode = match (export, labels, out) {
        (true, None, Some(out)) => Mode::ExportLabels { out },
        (false, Some(labels), None) => Mode::Evaluate { labels },
        _ => return Err(USAGE.to_string()),
    };
    Ok(Args { mode, db })
}

fn open_library(db: Option<PathBuf>) -> Result<Library, String> {
    let db_path = match db {
        Some(p) => p,
        None => Library::default_db_path().map_err(|e| e.to_string())?,
    };
    Library::open(&db_path).map_err(|e| format!("{}: {e}", db_path.display()))
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    match args.mode {
        Mode::Evaluate { labels } => {
            let text = std::fs::read_to_string(&labels)
                .map_err(|e| format!("cannot read {}: {e}", labels.display()))?;
            let rows = parse_labels_csv(&text).map_err(|e| format!("{}: {e}", labels.display()))?;
            let lib = open_library(args.db)?;
            let report = evaluate_library(&lib, &rows).map_err(|e| e.to_string())?;
            println!("labels: {} rows from {}", rows.len(), labels.display());
            println!("library: {}\n", lib.path().display());
            print!("{report}");
            Ok(report.pass())
        }
        Mode::ExportLabels { out } => {
            let lib = open_library(args.db)?;
            let rows = export_labels(&lib).map_err(|e| e.to_string())?;
            std::fs::write(&out, labels_to_csv(&rows))
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("library: {}", lib.path().display());
            println!("exported {} labeled rows to {}", rows.len(), out.display());
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}
