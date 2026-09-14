-- Schema version 2 (U7, KTD4): the trained category head.
--
-- One row (id = 1) holds the serialized softmax weights, a monotonically
-- increasing version, and the id of the newest `corrections` row that was
-- part of the training set, so the engine can count corrections made since.

CREATE TABLE category_head (
    id                 INTEGER PRIMARY KEY CHECK (id = 1),
    version            INTEGER NOT NULL,
    weights            BLOB NOT NULL,
    last_correction_id INTEGER NOT NULL DEFAULT 0,
    trained_at         INTEGER NOT NULL DEFAULT (unixepoch())
);
