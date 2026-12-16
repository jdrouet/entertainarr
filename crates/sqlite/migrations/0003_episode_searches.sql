ALTER TABLE episodes ADD COLUMN searched_at INTEGER;
ALTER TABLE episodes ADD COLUMN search_failed INTEGER NOT NULL DEFAULT 0 CHECK (search_failed IN (0, 1));
ALTER TABLE episodes ADD COLUMN torrent_hash TEXT;
