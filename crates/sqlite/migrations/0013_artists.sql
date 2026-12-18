CREATE TABLE artists (
    mbid TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT,
    country TEXT,
    disambiguation TEXT
) STRICT;

CREATE TABLE albums (
    mbid TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    year INTEGER,
    in_library INTEGER NOT NULL DEFAULT 0 CHECK (in_library IN (0, 1))
) STRICT;

CREATE TABLE artist_albums (
    artist_id TEXT NOT NULL REFERENCES artists(mbid) ON DELETE CASCADE,
    album_id TEXT NOT NULL REFERENCES albums(mbid),
    PRIMARY KEY (artist_id, album_id)
) STRICT;
