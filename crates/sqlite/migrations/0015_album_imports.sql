ALTER TABLE albums ADD COLUMN import_error TEXT;
ALTER TABLE albums ADD COLUMN needs_check INTEGER NOT NULL DEFAULT 0 CHECK (needs_check IN (0, 1));
