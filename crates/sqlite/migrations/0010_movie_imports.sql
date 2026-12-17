ALTER TABLE movies ADD COLUMN in_library INTEGER NOT NULL DEFAULT 0 CHECK (in_library IN (0, 1));
ALTER TABLE movies ADD COLUMN import_error TEXT;
