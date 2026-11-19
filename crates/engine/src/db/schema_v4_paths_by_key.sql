-- The default listing sorts every present path by its folded key. Without
-- an index the whole library is sorted for each page (0.2 to 0.4 s at
-- 140,000 paths); with it the first page is immediate. The unique
-- (root_id, rel_path_key) index already covers listings inside one root.
CREATE INDEX IF NOT EXISTS paths_by_key ON paths(rel_path_key);
