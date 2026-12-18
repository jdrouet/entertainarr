ALTER TABLE albums ADD COLUMN searched_at INTEGER;
ALTER TABLE albums ADD COLUMN search_failed INTEGER NOT NULL DEFAULT 0 CHECK (search_failed IN (0, 1));
ALTER TABLE albums ADD COLUMN torrent_hash TEXT;
CREATE INDEX artist_albums_album ON artist_albums(album_id);
