CREATE TABLE movies (
    tmdb_id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    release_date TEXT,
    poster_url TEXT,
    digital_release TEXT,
    physical_release TEXT
) STRICT;
