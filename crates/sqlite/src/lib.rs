//! SQLite adapter for the core session port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use entertainarr_core::{Error as CoreError, SessionStore};
use rusqlite::{Connection, OptionalExtension, params};

/// The database could not be opened or its schema created.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Error(#[from] rusqlite::Error);

#[derive(Debug)]
pub struct Sqlite {
    conn: Mutex<Connection>,
}

impl Sqlite {
    /// Opens the database at `path`, creating the schema if needed.
    ///
    /// # Errors
    /// Returns an error if the file cannot be opened or the schema cannot be created.
    pub fn open(path: &Path) -> Result<Self, Error> {
        let conn = Connection::open(path)?;
        conn.execute(
            "CREATE TABLE IF NOT EXISTS sessions (\
             token_hash BLOB PRIMARY KEY NOT NULL, \
             expires_at INTEGER NOT NULL) STRICT",
            [],
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    // ponytail: blocking calls under a mutex hold a tokio worker; move to spawn_blocking if it matters.
    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SessionStore for Sqlite {
    fn insert(&self, token_hash: &[u8], expires_at: i64) -> Result<(), CoreError> {
        self.conn()
            .execute(
                "INSERT INTO sessions (token_hash, expires_at) VALUES (?1, ?2)",
                params![token_hash, expires_at],
            )
            .map(|_| ())
            .map_err(|_| CoreError::Store)
    }

    fn expires_at(&self, token_hash: &[u8]) -> Result<Option<i64>, CoreError> {
        self.conn()
            .query_row(
                "SELECT expires_at FROM sessions WHERE token_hash = ?1",
                params![token_hash],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| CoreError::Store)
    }

    fn delete(&self, token_hash: &[u8]) -> Result<(), CoreError> {
        self.conn()
            .execute(
                "DELETE FROM sessions WHERE token_hash = ?1",
                params![token_hash],
            )
            .map(|_| ())
            .map_err(|_| CoreError::Store)
    }

    fn delete_expired(&self, now: i64) -> Result<(), CoreError> {
        self.conn()
            .execute("DELETE FROM sessions WHERE expires_at <= ?1", params![now])
            .map(|_| ())
            .map_err(|_| CoreError::Store)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_in(dir: &tempfile::TempDir) -> Sqlite {
        Sqlite::open(&dir.path().join("db.sqlite")).expect("open database")
    }

    #[test]
    fn session_survives_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir);
        store.insert(&[1; 32], 1_900_000_000).expect("insert");
        drop(store);
        let store = open_in(&dir);
        assert_eq!(
            store.expires_at(&[1; 32]).expect("lookup"),
            Some(1_900_000_000)
        );
    }

    #[test]
    fn delete_semantics() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir);
        store.insert(&[1; 32], 10).expect("insert a");
        store.insert(&[2; 32], 20).expect("insert b");
        store.delete(&[1; 32]).expect("delete a");
        assert_eq!(store.expires_at(&[1; 32]).expect("lookup a"), None);
        assert_eq!(store.expires_at(&[2; 32]).expect("lookup b"), Some(20));
        store.delete(&[9; 32]).expect("delete unknown");
        assert_eq!(store.expires_at(&[2; 32]).expect("lookup b"), Some(20));
    }

    #[test]
    fn delete_expired_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir);
        for (i, at) in [99, 100, 101].into_iter().enumerate() {
            store
                .insert(&[u8::try_from(i).expect("small"); 32], at)
                .expect("insert");
        }
        store.delete_expired(100).expect("purge");
        let left: Vec<_> = (0..3u8)
            .filter(|i| store.expires_at(&[*i; 32]).expect("lookup").is_some())
            .collect();
        assert_eq!(left, vec![2]);
    }
}
