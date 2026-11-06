-- Library schema, version 1 (KTD5, KTD6, KTD12, KTD13).
--
-- Identity: one `samples` row per content hash; `paths` rows are mutable
-- attributes pointing at a sample. Vectors live in a sqlite-vec vec0 virtual
-- table keyed by the sample id (rowid) so similarity can pre-filter with
-- `rowid IN (...)`.

CREATE TABLE roots (
    id        INTEGER PRIMARY KEY,
    -- Normalized absolute path: forward slashes, NFC, original case.
    path      TEXT NOT NULL,
    -- Case-folded form of `path`, used for uniqueness and nesting checks.
    path_key  TEXT NOT NULL UNIQUE,
    state     TEXT NOT NULL DEFAULT 'available'
              CHECK (state IN ('available', 'offline', 'removed'))
);

CREATE TABLE samples (
    id                   INTEGER PRIMARY KEY,
    -- `<size>:<blake3 hex>`; see crate::hash::ContentHash::key.
    content_hash         TEXT NOT NULL UNIQUE,
    size                 INTEGER NOT NULL,
    duration             REAL,
    analysis_state       TEXT NOT NULL DEFAULT 'listed'
                         CHECK (analysis_state IN (
                             'listed', 'described', 'embedded',
                             'categorized', 'failed', 'missing')),
    -- State to restore when a missing sample's path reappears with the same hash.
    state_before_missing TEXT,
    failure_reason       TEXT,
    -- Descriptors (filled by the analysis pipeline).
    bpm                  REAL,
    bpm_confidence       REAL,
    key                  TEXT,
    key_confidence       REAL,
    loudness_lufs        REAL,
    true_peak            REAL,
    brightness           REAL,
    is_loop              INTEGER,
    loop_confidence      REAL,
    -- Category head output and the producer's override.
    category             TEXT,
    category_confidence  REAL,
    corrected_category   TEXT,
    created_at           INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at           INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE paths (
    id           INTEGER PRIMARY KEY,
    sample_id    INTEGER NOT NULL REFERENCES samples(id) ON DELETE CASCADE,
    root_id      INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    -- Relative to the root: forward slashes, NFC, original case.
    rel_path     TEXT NOT NULL,
    -- Case-folded `rel_path`; unique per root (KTD13).
    rel_path_key TEXT NOT NULL,
    mtime        INTEGER NOT NULL,
    present      INTEGER NOT NULL DEFAULT 1,
    UNIQUE (root_id, rel_path_key)
);

CREATE INDEX paths_by_sample ON paths(sample_id);

CREATE TABLE corrections (
    id         INTEGER PRIMARY KEY,
    sample_id  INTEGER NOT NULL REFERENCES samples(id) ON DELETE CASCADE,
    -- NULL clears a correction and returns to the predicted category.
    category   TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE INDEX corrections_by_sample ON corrections(sample_id);

CREATE VIRTUAL TABLE vec_samples USING vec0(
    embedding float[960]
);
