CREATE TABLE movie_watched (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    movie_id INTEGER NOT NULL,
    PRIMARY KEY (user_id, movie_id)
) STRICT;
