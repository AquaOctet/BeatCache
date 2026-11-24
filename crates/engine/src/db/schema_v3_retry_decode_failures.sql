-- Re-list samples that failed only because of decoder bugs fixed alongside
-- this migration: the resampler rejecting inputs that are an exact multiple
-- of its chunk size, and WAV files with header quirks (short RIFF size,
-- padded or oversized fmt chunk) that the tolerant reader now handles.
-- The pipeline picks `listed` samples up again on the next start; files
-- that still cannot be decoded simply fail again with their reason.
UPDATE samples
SET analysis_state = 'listed',
    failure_reason = NULL,
    updated_at = unixepoch()
WHERE analysis_state = 'failed'
  AND (failure_reason LIKE 'analysis error: resample:%'
       OR failure_reason LIKE 'decode error: malformed stream: riff:%'
       OR failure_reason LIKE 'decode error: malformed stream: wav:%');
