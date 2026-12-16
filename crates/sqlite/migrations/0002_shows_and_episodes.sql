CREATE TABLE shows (
    tmdb_id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    first_air_date TEXT,
    poster_url TEXT
) STRICT;

CREATE TABLE episodes (
    show_id INTEGER NOT NULL REFERENCES shows(tmdb_id) ON DELETE CASCADE,
    season INTEGER NOT NULL,
    number INTEGER NOT NULL,
    title TEXT NOT NULL,
    air_date TEXT,
    in_library INTEGER NOT NULL DEFAULT 0 CHECK (in_library IN (0, 1)),
    PRIMARY KEY (show_id, season, number)
) STRICT;
