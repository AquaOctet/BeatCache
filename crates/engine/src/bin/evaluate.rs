//! SC1 evaluation command (U7).
//!
//! ```text
//! cargo run -p engine --bin evaluate -- --labels labels.csv [--db library.db]
//! ```
//!
//! The CSV has three columns, `path,category,is_loop`, one absolute path per
//! line (a header row is optional). Every path must be under a root of the
//! library and already categorized; unknown paths count as wrong. Prints
//! per-category precision and recall, overall accuracy, loop accuracy, and a
//! PASS/FAIL line against the SC1 thresholds. Exit status: 0 on PASS, 1 on
//! FAIL, 2 on a usage or I/O error.

use std::path::PathBuf;
use std::process::ExitCode;

use engine::analyze::evaluate::{evaluate_library, parse_labels_csv};
use engine::db::Library;

const USAGE: &str = "usage: evaluate --labels <labels.csv> [--db <library.db>]";

struct Args {
    labels: PathBuf,
    db: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut labels = None;
    let mut db = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--labels") => labels = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            Some("--db") => db = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            Some("-h" | "--help") => return Err(USAGE.to_string()),
            _ => return Err(format!("unexpected argument {arg:?}\n{USAGE}")),
        }
    }
    Ok(Args {
        labels: labels.ok_or(USAGE)?,
        db,
    })
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    let text = std::fs::read_to_string(&args.labels)
        .map_err(|e| format!("cannot read {}: {e}", args.labels.display()))?;
    let rows = parse_labels_csv(&text).map_err(|e| format!("{}: {e}", args.labels.display()))?;
    let db_path = match args.db {
        Some(p) => p,
        None => Library::default_db_path().map_err(|e| e.to_string())?,
    };
    let lib = Library::open(&db_path).map_err(|e| format!("{}: {e}", db_path.display()))?;
    let report = evaluate_library(&lib, &rows).map_err(|e| e.to_string())?;
    println!("labels: {} rows from {}", rows.len(), args.labels.display());
    println!("library: {}\n", db_path.display());
    print!("{report}");
    Ok(report.pass())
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
