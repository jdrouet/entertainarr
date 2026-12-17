ALTER TABLE movies ADD COLUMN searched_at INTEGER;
ALTER TABLE movies ADD COLUMN search_failed INTEGER NOT NULL DEFAULT 0 CHECK (search_failed IN (0, 1));
ALTER TABLE movies ADD COLUMN torrent_hash TEXT;
