# Users in SQLite, sessions end with their User

Users live in a `users` table (`username`, `username_key UNIQUE`, `password_hash`). The Admin is never a row (ADR-0006). A nullable `sessions.user_id REFERENCES users(id) ON DELETE CASCADE` records who owns a session, and NULL means the Admin, so every session stored before this change stays valid. The schema is versioned with `PRAGMA user_version`; version 1 creates `users` and adds the column in one transaction, and the same path serves fresh and old databases. Version 2 rebuilds `users` with `AUTOINCREMENT`, so a removed User's id is never reused and a stale remove request cannot delete a later User. The rebuild runs with foreign keys off so that dropping the old table does not fire the session cascade. Ids freed before the upgrade, above the highest remaining id, are not protected.

Usernames are unique ignoring case. The key is the username uppercased then lowercased, which approximates Unicode case folding (`Straße` and `STRASSE` match, as do `ΟΔΟΣ` and `οδοσ`); no Unicode normalization is applied, so composed and decomposed forms differ. The database enforces uniqueness, and the adapter maps the unique-constraint error to `UsernameTaken`, so concurrent creates cannot both succeed. The Admin's name is reserved by the use case, not the table, and the Admin check in sign-in runs first. A User's username is trimmed of surrounding whitespace (as Rust's `str::trim` defines it) before it is validated, stored or looked up at sign-in, and a name that is empty after trimming is refused; the Admin's username is compared exactly as configured, without trimming or case folding. Every sign-in that is not the Admin's verifies the Admin hash and then one User-side hash: the User's own, or a fixed dummy hash with the same argon2 parameters when no User matches or the name is blank after trimming, so these attempts cost the same work.

Removing a User deletes their row and the cascade deletes their sessions in the same statement. The connection enables `foreign_keys`, whose default depends on how SQLite was built. As a second line of defence, the session lookup joins `users` and refuses a session whose `user_id` has no User, because that row would otherwise read as the Admin's.

Considered options:

- Deleting sessions explicitly in a transaction: rejected because it does not cover a User removed during their own sign-in, and a later delete path could forget it.
- An `owner` text column: rejected because it needs a CHECK constraint and buys nothing over a nullable foreign key.
- `COLLATE NOCASE`: rejected because it folds ASCII only, so `Émile` and `émile` would both be accepted.
- Plain `to_lowercase` as the key: rejected because `Straße` and `STRASSE` would stay distinct.
- A case-folding dependency: rejected for household scale.
