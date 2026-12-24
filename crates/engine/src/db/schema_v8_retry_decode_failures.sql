-- Re-list samples that failed for reasons fixed alongside this migration: MP3
-- stored in a WAV file, MP3s with single damaged frames, and WAV files that
-- end early. Protected Ableton samples get a reason that says so.
-- Files that still cannot be decoded simply fail again with their reason.
UPDATE samples
SET analysis_state = 'listed',
    failure_reason = NULL,
    updated_at = unixepoch()
WHERE analysis_state = 'failed'
  AND (failure_reason LIKE 'unsupported audio format: wav:%'
       OR failure_reason LIKE 'unsupported audio format: aifc:%'
       OR failure_reason LIKE 'decode error: malformed stream: mp%'
       OR failure_reason LIKE 'file is truncated:%');
