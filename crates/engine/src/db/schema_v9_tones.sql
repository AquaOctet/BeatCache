-- Schema version 9: what ranks similar sounds besides the vector. Samples with
-- a vector have a row, unless an older version has added them since.
CREATE TABLE IF NOT EXISTS tones (
    sample_id INTEGER PRIMARY KEY REFERENCES samples(id) ON DELETE CASCADE,
    -- How much of the vector is what all sounds have in common.
    common    REAL NOT NULL,
    -- See crate::analyze::tone::Tone. NULL until the pipeline has read the
    -- file, for a sample embedded before this version.
    tone      BLOB
);
