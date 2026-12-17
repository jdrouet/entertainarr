ALTER TABLE movies ADD COLUMN direct INTEGER NOT NULL DEFAULT 1 CHECK (direct IN (0, 1));
CREATE TABLE people (tmdb_id INTEGER PRIMARY KEY, name TEXT NOT NULL, profile_url TEXT) STRICT;
CREATE TABLE person_movies (
    person_id INTEGER NOT NULL REFERENCES people(tmdb_id) ON DELETE CASCADE,
    movie_id INTEGER NOT NULL REFERENCES movies(tmdb_id),
    PRIMARY KEY (person_id, movie_id)
) STRICT;
