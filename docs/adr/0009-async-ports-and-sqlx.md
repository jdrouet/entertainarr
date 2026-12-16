# Async ports, and SQLite through sqlx

Storage calls block the tokio worker threads that serve requests, and the TMDB adapter needs async I/O. The port methods therefore return `impl Future<Output = …> + Send`, declared as plain `fn` in the trait. The `core` crate stays free of an async runtime (ADR-0002): its tests poll each future once with std's no-op waker, because the in-memory fakes never return `Pending`.

SQLite moves to an `sqlx` pool on tokio, with bundled SQLite and runtime-checked queries (no compile-time query macros, so the build needs no database). The schema is managed by sqlx migrations (`sqlx::migrate!`). The SQL files live in the sqlite crate's `migrations/` folder and are embedded at build time, so the image needs no files at runtime. Each schema change is one plain SQL file that sqlx applies and records. Migrations run on the pool when the database opens, and every pooled connection has `foreign_keys` on. This amends ADR-0008, which says only that "the connection" enables it. Applied migrations are never edited, because sqlx refuses to start on a changed checksum, and a schema change is one-way: an older image cannot open a newer database. A future migration that rebuilds a table referenced by a foreign key must turn foreign keys off itself, because the pragma is a no-op inside a transaction. That file starts with a `-- no-transaction` line, wraps the rebuild in its own `BEGIN`/`COMMIT`, and turns foreign keys back on, since its connection returns to the pool.

sqlx keeps its defaults: no journal mode is set, so existing databases keep theirs; busy timeout 5 s; at most 10 pooled connections.

Considered options:

- `rusqlite` with `spawn_blocking`, or `tokio-rusqlite`: rejected because both serialise every call on one connection.
- Native `async fn` in the port traits: rejected because the trait cannot promise `Send` for the returned future, and the `async_fn_in_trait` lint warns about it.
- `async-trait`: rejected because it boxes every future and adds a dependency.
- Hand-written `PRAGMA user_version` steps: rejected because no database was deployed, so no upgrade path needs them. They and their upgrade path were dropped without a bridge (user decision 2026-12-16).
