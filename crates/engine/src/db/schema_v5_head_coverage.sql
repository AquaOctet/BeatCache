-- How many embedded samples the library held when the stored category head
-- was trained *and* applied to every one of them. 0 means "never fully
-- applied", so heads stored by earlier versions (trained once, on the first
-- few labeled samples of the first scan) are retrained on the next start.
ALTER TABLE category_head ADD COLUMN vectors_at_training INTEGER NOT NULL DEFAULT 0;
