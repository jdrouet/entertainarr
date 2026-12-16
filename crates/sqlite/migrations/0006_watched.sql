CREATE TABLE watched (
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    show_id INTEGER NOT NULL,
    season INTEGER NOT NULL,
    number INTEGER NOT NULL,
    PRIMARY KEY (user_id, show_id, season, number)
) STRICT;
