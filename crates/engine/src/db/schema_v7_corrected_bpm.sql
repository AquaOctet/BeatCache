-- Schema version 7: the tempo the owner chose for a sample. NULL means none;
-- analysis never writes it.
ALTER TABLE samples ADD COLUMN corrected_bpm REAL;
