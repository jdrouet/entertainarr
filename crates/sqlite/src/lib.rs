//! SQLite adapter for the core session and user ports.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::path::Path;

use entertainarr_core::{
    Error as CoreError, PasswordHash, Session, SessionStore, User, UserId, UserStore, Username,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Connection, SqliteConnection, SqlitePool};

/// The database could not be opened or its schema created.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Error(#[from] sqlx::Error);

#[derive(Debug)]
pub struct Sqlite {
    pool: SqlitePool,
}

impl Sqlite {
    /// Opens the database at `path`, creating the schema if needed.
    ///
    /// # Errors
    /// Returns an error if the file cannot be opened or the schema cannot be created.
    pub async fn open(path: &Path) -> Result<Self, Error> {
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true);
        // Off while migrating: dropping `users` would otherwise cascade and delete
        // every User session, and the pragma is a no-op inside a transaction.
        let mut conn = SqliteConnection::connect_with(&opts.clone().foreign_keys(false)).await?;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS sessions (\
             token_hash BLOB PRIMARY KEY NOT NULL, \
             expires_at INTEGER NOT NULL) STRICT",
        )
        .execute(&mut conn)
        .await?;
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut conn)
            .await?;
        if version < 1 {
            let mut tx = conn.begin().await?;
            sqlx::raw_sql(
                "CREATE TABLE users (\
                 id INTEGER PRIMARY KEY, \
                 username TEXT NOT NULL, \
                 username_key TEXT NOT NULL UNIQUE, \
                 password_hash TEXT NOT NULL) STRICT; \
                 ALTER TABLE sessions ADD COLUMN \
                 user_id INTEGER REFERENCES users(id) ON DELETE CASCADE; \
                 PRAGMA user_version = 1;",
            )
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        if version < 2 {
            let mut tx = conn.begin().await?;
            sqlx::raw_sql(
                "CREATE TABLE users_new (\
                 id INTEGER PRIMARY KEY AUTOINCREMENT, \
                 username TEXT NOT NULL, \
                 username_key TEXT NOT NULL UNIQUE, \
                 password_hash TEXT NOT NULL) STRICT; \
                 INSERT INTO users_new SELECT id, username, username_key, password_hash FROM users; \
                 DROP TABLE users; \
                 ALTER TABLE users_new RENAME TO users; \
                 PRAGMA user_version = 2;",
            )
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        conn.close().await?;
        // On for every pooled connection; the session cascade depends on it.
        let pool = SqlitePoolOptions::new()
            .connect_with(opts.foreign_keys(true))
            .await?;
        Ok(Self { pool })
    }
}

impl SessionStore for Sqlite {
    async fn insert(
        &self,
        token_hash: &[u8],
        user: Option<UserId>,
        expires_at: i64,
    ) -> Result<(), CoreError> {
        sqlx::query("INSERT INTO sessions (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)")
            .bind(token_hash)
            .bind(user.map(UserId::get))
            .bind(expires_at)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|_| CoreError::Store)
    }

    async fn find(&self, token_hash: &[u8]) -> Result<Option<Session>, CoreError> {
        // A set user_id with no matching User must not read as the Admin.
        let row: Option<(i64, Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT s.expires_at, u.id, u.username FROM sessions s \
             LEFT JOIN users u ON u.id = s.user_id \
             WHERE s.token_hash = ?1 AND (s.user_id IS NULL OR u.id IS NOT NULL)",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| CoreError::Store)?;
        row.map(|(expires_at, id, name)| {
            let user = id
                .zip(name)
                .map(|(id, name)| user_from(id, name))
                .transpose()?;
            Ok(Session { expires_at, user })
        })
        .transpose()
    }

    async fn delete(&self, token_hash: &[u8]) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM sessions WHERE token_hash = ?1")
            .bind(token_hash)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|_| CoreError::Store)
    }

    async fn delete_expired(&self, now: i64) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM sessions WHERE expires_at <= ?1")
            .bind(now)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|_| CoreError::Store)
    }
}

impl UserStore for Sqlite {
    async fn insert_user(
        &self,
        username: &Username,
        hash: &PasswordHash,
    ) -> Result<UserId, CoreError> {
        sqlx::query("INSERT INTO users (username, username_key, password_hash) VALUES (?1, ?2, ?3)")
            .bind(username.as_str())
            .bind(username.key())
            .bind(hash.as_str())
            .execute(&self.pool)
            .await
            .map(|result| UserId::new(result.last_insert_rowid()))
            .map_err(|e| match e {
                sqlx::Error::Database(e) if e.is_unique_violation() => CoreError::UsernameTaken,
                _ => CoreError::Store,
            })
    }

    async fn find_user(
        &self,
        username: &Username,
    ) -> Result<Option<(User, PasswordHash)>, CoreError> {
        let row: Option<(i64, String, String)> =
            sqlx::query_as("SELECT id, username, password_hash FROM users WHERE username_key = ?1")
                .bind(username.key())
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| CoreError::Store)?;
        row.map(|(id, name, hash)| {
            let hash = PasswordHash::new(hash).map_err(|_| CoreError::Store)?;
            Ok((user_from(id, name)?, hash))
        })
        .transpose()
    }

    async fn list_users(&self) -> Result<Vec<User>, CoreError> {
        let rows: Vec<(i64, String)> =
            sqlx::query_as("SELECT id, username FROM users ORDER BY username_key, id")
                .fetch_all(&self.pool)
                .await
                .map_err(|_| CoreError::Store)?;
        rows.into_iter()
            .map(|(id, name)| user_from(id, name))
            .collect()
    }

    async fn delete_user(&self, id: UserId) -> Result<bool, CoreError> {
        sqlx::query("DELETE FROM users WHERE id = ?1")
            .bind(id.get())
            .execute(&self.pool)
            .await
            .map(|result| result.rows_affected() > 0)
            .map_err(|_| CoreError::Store)
    }
}

fn user_from(id: i64, username: String) -> Result<User, CoreError> {
    Ok(User {
        id: UserId::new(id),
        username: Username::new(username).map_err(|_| CoreError::Store)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn open_in(dir: &tempfile::TempDir) -> Sqlite {
        Sqlite::open(&dir.path().join("db.sqlite"))
            .await
            .expect("open database")
    }

    async fn raw(path: &Path) -> SqliteConnection {
        SqliteConnection::connect_with(
            &SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .foreign_keys(false),
        )
        .await
        .expect("raw open")
    }

    fn admin_session(expires_at: i64) -> Session {
        Session {
            expires_at,
            user: None,
        }
    }

    fn username(name: &str) -> Username {
        Username::new(name.into()).expect("username")
    }

    fn hash() -> PasswordHash {
        entertainarr_core::hash_password("pw", &[7; 16]).expect("hash")
    }

    async fn add(store: &Sqlite, name: &str) -> UserId {
        store
            .insert_user(&username(name), &hash())
            .await
            .expect("insert user")
    }

    #[tokio::test]
    async fn old_database_keeps_admin_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let mut old = raw(&path).await;
        sqlx::raw_sql(
            "CREATE TABLE sessions (token_hash BLOB PRIMARY KEY NOT NULL, \
             expires_at INTEGER NOT NULL) STRICT; \
             INSERT INTO sessions VALUES (x'01', 500);",
        )
        .execute(&mut old)
        .await
        .expect("old schema");
        old.close().await.expect("close");
        let store = Sqlite::open(&path).await.expect("open");
        assert_eq!(
            store.find(&[1]).await.expect("lookup"),
            Some(admin_session(500))
        );
        drop(store);
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut raw(&path).await)
            .await
            .expect("version");
        assert_eq!(version, 2);
        Sqlite::open(&path).await.expect("second open");
    }

    #[tokio::test]
    async fn removed_users_id_is_not_reused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        assert!(store.delete_user(bob).await.expect("delete"));
        let carol = add(&store, "carol").await;
        assert_ne!(carol, bob);
    }

    fn hash_of(password: &str) -> String {
        entertainarr_core::hash_password(password, &[7; 16])
            .expect("hash")
            .as_str()
            .to_owned()
    }

    async fn signs_in(store: Sqlite, name: &str, password: &str) -> bool {
        let admin = entertainarr_core::Admin::new(username("admin"), hash());
        let auth = entertainarr_core::Auth::new(
            admin,
            store,
            |b| {
                b.fill(1);
                Ok(())
            },
            || 0,
        );
        auth.sign_in(name, password)
            .await
            .expect("sign in")
            .is_some()
    }

    #[tokio::test]
    async fn version_two_database_keeps_users_sessions_and_sign_in() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let mut old = raw(&path).await;
        sqlx::raw_sql(
            "CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, \
             username TEXT NOT NULL, username_key TEXT NOT NULL UNIQUE, \
             password_hash TEXT NOT NULL) STRICT; \
             CREATE TABLE sessions (token_hash BLOB PRIMARY KEY NOT NULL, \
             expires_at INTEGER NOT NULL, \
             user_id INTEGER REFERENCES users(id) ON DELETE CASCADE) STRICT; \
             INSERT INTO sessions VALUES (x'01', 10, NULL);",
        )
        .execute(&mut old)
        .await
        .expect("v2 schema");
        for (id, name, password) in [(3_i64, "alice", "alice-pw"), (7, "bob", "bob-pw")] {
            sqlx::query("INSERT INTO users VALUES (?1, ?2, ?2, ?3)")
                .bind(id)
                .bind(name)
                .bind(hash_of(password))
                .execute(&mut old)
                .await
                .expect("insert user");
            sqlx::query("INSERT INTO sessions VALUES (?1, 10, ?2)")
                .bind(&[u8::try_from(id).expect("small id")][..])
                .bind(id)
                .execute(&mut old)
                .await
                .expect("insert session");
        }
        sqlx::raw_sql(
            "INSERT INTO users VALUES (9, 'carol', 'carol', 'h'); \
             DELETE FROM users WHERE id = 9; \
             PRAGMA user_version = 2;",
        )
        .execute(&mut old)
        .await
        .expect("burn id 9");
        old.close().await.expect("close");
        let store = Sqlite::open(&path).await.expect("open");
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut raw(&path).await)
            .await
            .expect("version");
        assert_eq!(version, 2);
        let ids: Vec<_> = store
            .list_users()
            .await
            .expect("list")
            .into_iter()
            .map(|u| (u.username.as_str().to_owned(), u.id))
            .collect();
        assert_eq!(
            ids,
            [
                ("alice".to_owned(), UserId::new(3)),
                ("bob".to_owned(), UserId::new(7))
            ]
        );
        for (token, id) in [(1u8, None), (3, Some(3)), (7, Some(7))] {
            let session = store.find(&[token]).await.expect("find").expect("session");
            assert_eq!(session.user.map(|u| u.id), id.map(UserId::new));
        }
        assert!(add(&store, "dave").await.get() > 9);
        assert!(signs_in(store, "alice", "alice-pw").await);
    }

    #[tokio::test]
    async fn version_one_database_upgrades_keeping_ids_and_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let mut old = raw(&path).await;
        sqlx::raw_sql(
            "CREATE TABLE sessions (token_hash BLOB PRIMARY KEY NOT NULL, \
             expires_at INTEGER NOT NULL, \
             user_id INTEGER REFERENCES users(id) ON DELETE CASCADE) STRICT; \
             CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL, \
             username_key TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL) STRICT;",
        )
        .execute(&mut old)
        .await
        .expect("v1 schema");
        for (id, name) in [(3_i64, "alice"), (7, "bob")] {
            sqlx::query("INSERT INTO users VALUES (?1, ?2, ?2, ?3)")
                .bind(id)
                .bind(name)
                .bind(hash_of(&format!("{name}-pw")))
                .execute(&mut old)
                .await
                .expect("insert user");
        }
        sqlx::raw_sql(
            "INSERT INTO sessions VALUES (x'01', 10, 3), (x'02', 10, 7), (x'03', 10, NULL); \
             PRAGMA user_version = 1;",
        )
        .execute(&mut old)
        .await
        .expect("v1 data");
        old.close().await.expect("close");
        let store = Sqlite::open(&path).await.expect("open");
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&mut raw(&path).await)
            .await
            .expect("version");
        assert_eq!(version, 2);
        let ids: Vec<_> = store
            .list_users()
            .await
            .expect("list")
            .into_iter()
            .map(|u| (u.username.as_str().to_owned(), u.id))
            .collect();
        assert_eq!(
            ids,
            [
                ("alice".to_owned(), UserId::new(3)),
                ("bob".to_owned(), UserId::new(7))
            ]
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions")
                .fetch_one(&mut raw(&path).await)
                .await
                .expect("count"),
            3
        );
        for (token, id) in [(1u8, Some(3)), (2, Some(7)), (3, None)] {
            let session = store.find(&[token]).await.expect("find").expect("session");
            assert_eq!(session.user.map(|u| u.id), id.map(UserId::new));
        }
        assert!(store.delete_user(UserId::new(7)).await.expect("delete"));
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions")
                .fetch_one(&mut raw(&path).await)
                .await
                .expect("count"),
            2
        );
        assert!(store.find(&[2]).await.expect("find").is_none());
        assert!(store.find(&[1]).await.expect("find").is_some());
        let carol = add(&store, "carol").await;
        assert!(carol.get() > 7);
        assert!(signs_in(store, "alice", "alice-pw").await);
    }

    #[tokio::test]
    async fn usernames_are_unique_ignoring_case() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        add(&store, "Alice").await;
        add(&store, "Straße").await;
        for taken in ["aLiCe", "STRASSE"] {
            let err = store.insert_user(&username(taken), &hash()).await;
            assert!(matches!(err, Err(CoreError::UsernameTaken)), "{taken}");
        }
    }

    #[tokio::test]
    async fn user_found_by_any_case_with_hash() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let id = add(&store, "Alice").await;
        let (user, found) = store
            .find_user(&username("aLICE"))
            .await
            .expect("lookup")
            .expect("found");
        assert_eq!(user.id, id);
        assert_eq!(user.username.as_str(), "Alice");
        assert_eq!(found.as_str(), hash().as_str());
        assert!(
            store
                .find_user(&username("bob"))
                .await
                .expect("lookup")
                .is_none()
        );
    }

    #[tokio::test]
    async fn users_listed_by_username() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        for name in ["bob", "alice", "ALAN"] {
            add(&store, name).await;
        }
        let names: Vec<_> = store
            .list_users()
            .await
            .expect("list")
            .into_iter()
            .map(|u| u.username.as_str().to_owned())
            .collect();
        assert_eq!(names, ["ALAN", "alice", "bob"]);
    }

    #[tokio::test]
    async fn removing_a_user_deletes_only_their_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = Sqlite::open(&path).await.expect("open");
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        store.insert(&[1; 32], None, 10).await.expect("admin");
        store
            .insert(&[2; 32], Some(alice), 10)
            .await
            .expect("alice");
        store.insert(&[3; 32], Some(bob), 10).await.expect("bob");
        drop(store);
        let store = Sqlite::open(&path).await.expect("reopen");
        assert!(store.delete_user(alice).await.expect("delete"));
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions")
                .fetch_one(&mut raw(&path).await)
                .await
                .expect("count"),
            2
        );
        assert!(store.find(&[1; 32]).await.expect("admin").is_some());
        let bob = User {
            id: bob,
            username: username("bob"),
        };
        assert_eq!(
            store.find(&[3; 32]).await.expect("bob"),
            Some(Session {
                expires_at: 10,
                user: Some(bob),
            })
        );
        assert!(!store.delete_user(UserId::new(99)).await.expect("unknown"));
    }

    #[tokio::test]
    async fn session_of_vanished_user_is_not_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let id = add(&store, "alice").await;
        store.insert(&[1; 32], Some(id), 10).await.expect("insert");
        sqlx::raw_sql("DELETE FROM users")
            .execute(&mut raw(&dir.path().join("db.sqlite")).await)
            .await
            .expect("raw delete");
        assert_eq!(store.find(&[1; 32]).await.expect("lookup"), None);
    }

    #[tokio::test]
    async fn session_survives_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        store
            .insert(&[1; 32], None, 1_900_000_000)
            .await
            .expect("insert");
        drop(store);
        let store = open_in(&dir).await;
        assert_eq!(
            store.find(&[1; 32]).await.expect("lookup"),
            Some(admin_session(1_900_000_000))
        );
    }

    #[tokio::test]
    async fn delete_semantics() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        store.insert(&[1; 32], None, 10).await.expect("insert a");
        store.insert(&[2; 32], None, 20).await.expect("insert b");
        store.delete(&[1; 32]).await.expect("delete a");
        assert_eq!(store.find(&[1; 32]).await.expect("lookup a"), None);
        assert_eq!(
            store.find(&[2; 32]).await.expect("lookup b"),
            Some(admin_session(20))
        );
        store.delete(&[9; 32]).await.expect("delete unknown");
        assert_eq!(
            store.find(&[2; 32]).await.expect("lookup b"),
            Some(admin_session(20))
        );
    }

    #[tokio::test]
    async fn delete_expired_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        for (i, at) in [99, 100, 101].into_iter().enumerate() {
            store
                .insert(&[u8::try_from(i).expect("small"); 32], None, at)
                .await
                .expect("insert");
        }
        store.delete_expired(100).await.expect("purge");
        let mut left = Vec::new();
        for i in 0..3u8 {
            if store.find(&[i; 32]).await.expect("lookup").is_some() {
                left.push(i);
            }
        }
        assert_eq!(left, vec![2]);
    }

    #[tokio::test]
    async fn every_pooled_connection_enforces_foreign_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let mut held = Vec::new();
        for _ in 0..store.pool.options().get_max_connections() {
            held.push(store.pool.acquire().await.expect("acquire"));
        }
        for conn in &mut held {
            let on: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
                .fetch_one(&mut **conn)
                .await
                .expect("pragma");
            assert_eq!(on, 1);
        }
    }
}
