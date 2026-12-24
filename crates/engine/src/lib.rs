//! Sample organizer engine.
//!
//! A pure Rust library that owns the sample library: scanning, analysis,
//! search, and playback. The Tauri desktop app in `apps/desktop` is its first
//! client; the crate has no UI dependencies so other frontends can reuse it.

pub mod analyze;
pub mod db;
pub mod hash;
pub mod path;
pub mod player;
pub mod progress;
pub mod scan;
pub mod search;
pub mod tempo;

pub use analyze::pipeline::{Pipeline, PipelineConfig, PipelineHandle};
pub use db::Library;
pub use progress::Progress;

/// Returns the engine crate version as declared in `Cargo.toml`.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_non_empty() {
        assert!(!super::version().is_empty());
    }
}
