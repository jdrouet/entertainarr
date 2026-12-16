# Async ports, and SQLite through sqlx

Storage calls block the tokio worker threads that serve requests, and the TMDB adapter needs async I/O. The port methods therefore return `impl Future<Output = …> + Send`, declared as plain `fn` in the trait. The `core` crate stays free of an async runtime (ADR-0002): its tests poll each future once with std's no-op waker, because the in-memory fakes never return `Pending`.

SQLite moves to an `sqlx` pool on tokio, with bundled SQLite and runtime-checked queries (no compile-time macros, so the build needs no database). The schema keeps the `PRAGMA user_version` steps of ADR-0008. They run on one dedicated connection with foreign keys off, before the pool opens, so the version 2 table rebuild still does not fire the session cascade. Every pooled connection then turns `foreign_keys` on. This amends ADR-0008, which says only that "the connection" enables it.

sqlx keeps its defaults: no journal mode is set, so existing databases keep theirs; busy timeout 5 s; at most 10 pooled connections.

Considered options:

- `rusqlite` with `spawn_blocking`, or `tokio-rusqlite`: rejected because both serialise every call on one connection.
- Native `async fn` in the port traits: rejected because the trait cannot promise `Send` for the returned future, and the `async_fn_in_trait` lint warns about it.
- `async-trait`: rejected because it boxes every future and adds a dependency.
- The `sqlx` migrations table: rejected because deployed databases have none, and bootstrapping it would duplicate the `user_version` steps.
