//! Admin sign-in use cases. No I/O: entropy and the clock are injected.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::fmt;

use argon2::Argon2;
use argon2::password_hash::{
    self, PasswordHasher, PasswordVerifier,
    phc::{self, PasswordHash as PhcHash},
};
use sha2::{Digest, Sha256};

/// Sessions last 30 days from sign-in; expiry does not slide.
pub const SESSION_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// Why a core use case failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The admin username is empty.
    #[error("admin username must not be empty")]
    EmptyUsername,
    /// The configured admin password hash is not a PHC string.
    #[error("invalid admin password hash: {0}")]
    InvalidPasswordHash(phc::Error),
    /// The configured admin password hash uses another algorithm.
    #[error("admin password hash must use argon2id")]
    NotArgon2id,
    /// Argon2 rejected the salt or password.
    #[error("cannot hash password: {0}")]
    Hash(password_hash::Error),
    /// Another User or the Admin already has this username, ignoring case.
    #[error("username already taken")]
    UsernameTaken,
    /// The session or user store failed.
    #[error("session store failed")]
    Store,
    /// The entropy source failed.
    #[error("no entropy available")]
    Entropy,
}

/// Persistence port for sessions, keyed by the SHA-256 of the token.
pub trait SessionStore: Send + Sync + 'static {
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn insert(&self, token_hash: &[u8], user: Option<UserId>, expires_at: i64)
    -> Result<(), Error>;
    /// Returns `None` for an unknown session or one whose User was removed.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn find(&self, token_hash: &[u8]) -> Result<Option<Session>, Error>;
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn delete(&self, token_hash: &[u8]) -> Result<(), Error>;
    /// Removes sessions whose `expires_at <= now`.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn delete_expired(&self, now: i64) -> Result<(), Error>;
}

/// Persistence port for Users. Usernames are unique by [`Username::key`].
pub trait UserStore: Send + Sync + 'static {
    /// # Errors
    /// Returns [`Error::UsernameTaken`] if the key exists, or an error if the store fails.
    fn insert_user(&self, username: &Username, hash: &PasswordHash) -> Result<UserId, Error>;
    /// Finds a User by username key.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn find_user(&self, username: &Username) -> Result<Option<(User, PasswordHash)>, Error>;
    /// Lists Users ordered by username key, then id.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn list_users(&self) -> Result<Vec<User>, Error>;
    /// Returns `false` for an unknown id. The User's sessions are removed with them.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn delete_user(&self, id: UserId) -> Result<bool, Error>;
}

/// A User's store identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserId(i64);

impl UserId {
    #[must_use]
    pub fn new(id: i64) -> Self {
        Self(id)
    }

    #[must_use]
    pub fn get(self) -> i64 {
        self.0
    }
}

/// An account created by the Admin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: UserId,
    pub username: Username,
}

/// A stored session; `user` is `None` for the Admin.
#[derive(Debug, PartialEq, Eq)]
pub struct Session {
    pub expires_at: i64,
    pub user: Option<User>,
}

/// A non-empty username.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Username(String);

impl Username {
    /// # Errors
    /// Returns an error if `username` is empty.
    pub fn new(username: String) -> Result<Self, Error> {
        if username.is_empty() {
            return Err(Error::EmptyUsername);
        }
        Ok(Self(username))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The uniqueness key: uppercased then lowercased, which approximates
    /// Unicode case folding (`Straße` and `STRASSE` match). No normalization.
    #[must_use]
    pub fn key(&self) -> String {
        self.0.to_uppercase().to_lowercase()
    }
}

/// A PHC password hash that uses `argon2id`.
pub struct PasswordHash(String);

impl fmt::Debug for PasswordHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PasswordHash(<redacted>)")
    }
}

impl PasswordHash {
    /// # Errors
    /// Returns an error unless `hash` is a PHC string using `argon2id`.
    pub fn new(hash: String) -> Result<Self, Error> {
        let parsed = PhcHash::new(&hash).map_err(Error::InvalidPasswordHash)?;
        if parsed.algorithm.as_str() != "argon2id" {
            return Err(Error::NotArgon2id);
        }
        Ok(Self(hash))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The one account defined in the configuration.
pub struct Admin {
    username: Username,
    password_hash: PasswordHash,
}

// The password hash stays out of debug output.
impl fmt::Debug for Admin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Admin")
            .field("username", &self.username.as_str())
            .finish_non_exhaustive()
    }
}

impl Admin {
    #[must_use]
    pub fn new(username: Username, password_hash: PasswordHash) -> Self {
        Self {
            username,
            password_hash,
        }
    }

    #[must_use]
    pub fn username(&self) -> &str {
        self.username.as_str()
    }
}

/// Hashes `password` with argon2id and default parameters.
///
/// # Errors
/// Returns an error if the salt or password is rejected by argon2.
pub fn hash_password(password: &str, salt: &[u8; 16]) -> Result<PasswordHash, Error> {
    Argon2::default()
        .hash_password_with_salt(password.as_bytes(), salt)
        .map(|h| PasswordHash(h.to_string()))
        .map_err(Error::Hash)
}

type FillRandom = fn(&mut [u8]) -> Result<(), Error>;

#[derive(Debug)]
pub struct Auth<S> {
    admin: Admin,
    sessions: S,
    fill_random: FillRandom,
    now: fn() -> i64,
}

impl<S: SessionStore> Auth<S> {
    /// `fill_random` supplies entropy and `now` the unix time in seconds.
    #[must_use]
    pub fn new(admin: Admin, sessions: S, fill_random: FillRandom, now: fn() -> i64) -> Self {
        Self {
            admin,
            sessions,
            fill_random,
            now,
        }
    }

    /// Returns the new session token, or `None` for wrong credentials.
    ///
    /// # Errors
    /// Returns an error if entropy or the session store fails; no session is created.
    pub fn sign_in(&self, username: &str, password: &str) -> Result<Option<String>, Error> {
        // Verify the password on every attempt so timing does not reveal the username.
        let password_ok = Argon2::default()
            .verify_password(password.as_bytes(), self.admin.password_hash.as_str())
            .is_ok();
        if !(password_ok && username == self.admin.username.as_str()) {
            return Ok(None);
        }
        let mut bytes = [0u8; 32];
        (self.fill_random)(&mut bytes)?;
        let token = hex(&bytes);
        let now = (self.now)();
        // Purge first so a purge failure never leaves an orphan new session.
        self.sessions.delete_expired(now)?;
        self.sessions
            .insert(&digest(&token), None, now + SESSION_TTL_SECS)?;
        Ok(Some(token))
    }

    /// # Errors
    /// Returns an error if the session store fails.
    pub fn signed_in_admin(&self, token: &str) -> Result<Option<&Admin>, Error> {
        let key = digest(token);
        match self.sessions.find(&key)? {
            Some(session) if (self.now)() < session.expires_at => {
                Ok(session.user.is_none().then_some(&self.admin))
            }
            Some(_) => {
                self.sessions.delete(&key)?;
                Ok(None)
            }
            None => Ok(None),
        }
    }

    /// # Errors
    /// Returns an error if the session store fails.
    pub fn sign_out(&self, token: &str) -> Result<(), Error> {
        self.sessions.delete(&digest(token))
    }
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn hex(bytes: &[u8]) -> String {
    use fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use super::*;

    const NOW: i64 = 1_000_000;
    const TOKEN: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
    const TOKEN_DIGEST: [u8; 32] = [
        0x6c, 0x86, 0xc6, 0xaa, 0xc5, 0xfb, 0x24, 0xbc, 0xf5, 0xd9, 0x93, 0x9c, 0xb7, 0xd7, 0xd5,
        0x64, 0x5c, 0xe3, 0x94, 0x18, 0xf4, 0x49, 0xe0, 0x3b, 0x26, 0x2d, 0xd4, 0xfa, 0x14, 0xb4,
        0xb9, 0x2b,
    ];
    const ARGON2I_HASH: &str = "$argon2i$v=19$m=19456,t=2,p=1$BwcHBwcHBwcHBwcHBwcHBw$vVCt+V4FV4OhLMl2jhHZiNw/zIU15/oy1kz+bF06ID4";
    const PBKDF2_HASH: &str = "$pbkdf2-sha256$i=600000,l=32$BwcHBwcHBwcHBwcHBwcHBw$L+m1+bK2HlA7qFGhvbNmZT0gAsXa1rOSabpHbEq2R+k";

    type Rows = Arc<Mutex<HashMap<Vec<u8>, (i64, Option<UserId>)>>>;

    #[derive(Clone, Default)]
    struct Fake {
        rows: Rows,
        fail_purge: bool,
    }

    impl SessionStore for Fake {
        fn insert(
            &self,
            token_hash: &[u8],
            user: Option<UserId>,
            expires_at: i64,
        ) -> Result<(), Error> {
            self.rows
                .lock()
                .expect("lock")
                .insert(token_hash.to_vec(), (expires_at, user));
            Ok(())
        }
        fn find(&self, token_hash: &[u8]) -> Result<Option<Session>, Error> {
            Ok(self
                .rows
                .lock()
                .expect("lock")
                .get(token_hash)
                .map(|&(expires_at, user)| Session {
                    expires_at,
                    user: user.map(|id| User {
                        id,
                        username: Username("alice".into()),
                    }),
                }))
        }
        fn delete(&self, token_hash: &[u8]) -> Result<(), Error> {
            self.rows.lock().expect("lock").remove(token_hash);
            Ok(())
        }
        fn delete_expired(&self, now: i64) -> Result<(), Error> {
            if self.fail_purge {
                return Err(Error::Store);
            }
            self.rows
                .lock()
                .expect("lock")
                .retain(|_, (at, _)| *at > now);
            Ok(())
        }
    }

    fn now() -> i64 {
        NOW
    }

    const SEQUENTIAL: FillRandom = |b| {
        for (i, x) in b.iter_mut().enumerate() {
            *x = u8::try_from(i).expect("index fits in a byte");
        }
        Ok(())
    };

    const CONSTANT_FF: FillRandom = |b| {
        b.fill(0xff);
        Ok(())
    };

    fn failing(_: &mut [u8]) -> Result<(), Error> {
        Err(Error::Entropy)
    }

    fn admin() -> Admin {
        let hash = hash_password("correct horse", &[7; 16]).expect("hash");
        Admin::new(Username::new("admin".into()).expect("username"), hash)
    }

    fn auth_with(store: Fake, fill: FillRandom) -> Auth<Fake> {
        Auth::new(admin(), store, fill, now)
    }

    fn auth() -> (Auth<Fake>, Fake) {
        let store = Fake::default();
        (auth_with(store.clone(), SEQUENTIAL), store)
    }

    fn rows(store: &Fake) -> HashMap<Vec<u8>, i64> {
        let rows = store.rows.lock().expect("lock");
        rows.iter().map(|(k, &(at, _))| (k.clone(), at)).collect()
    }

    #[test]
    fn sign_in_token_and_digest_are_exact() {
        let (auth, store) = auth();
        let token = auth.sign_in("admin", "correct horse").expect("sign in");
        assert_eq!(token.as_deref(), Some(TOKEN));
        assert_eq!(
            rows(&store),
            HashMap::from([(TOKEN_DIGEST.to_vec(), NOW + SESSION_TTL_SECS)])
        );
    }

    #[test]
    fn wrong_credentials_get_no_session() {
        for (user, pass) in [("admin", "wrong"), ("eve", "correct horse"), ("", "")] {
            let (auth, store) = auth();
            assert_eq!(auth.sign_in(user, pass).expect("sign in"), None, "{user}");
            assert!(rows(&store).is_empty(), "{user}");
        }
    }

    #[test]
    fn token_identifies_admin() {
        let (auth, _) = auth();
        let token = auth
            .sign_in("admin", "correct horse")
            .expect("sign in")
            .expect("token");
        let admin = auth.signed_in_admin(&token).expect("lookup");
        assert_eq!(admin.map(Admin::username), Some("admin"));
        assert!(auth.signed_in_admin("deadbeef").expect("lookup").is_none());
    }

    #[test]
    fn user_session_does_not_identify_admin() {
        let (auth, store) = auth();
        store
            .insert(&digest("tok"), Some(UserId::new(1)), NOW + 1)
            .expect("pre-insert");
        assert!(auth.signed_in_admin("tok").expect("lookup").is_none());
    }

    #[test]
    fn username_key_folds_case() {
        for (a, b) in [
            ("Alice", "aLiCe"),
            ("Émile", "émile"),
            ("Straße", "STRASSE"),
            ("ΟΔΟΣ", "οδοσ"),
        ] {
            let key = |s: &str| Username::new(s.into()).expect("username").key();
            assert_eq!(key(a), key(b), "{a} vs {b}");
        }
    }

    #[test]
    fn expiry_boundary() {
        for (expires_at, valid) in [(NOW - 1, false), (NOW, false), (NOW + 1, true)] {
            let (auth, store) = auth();
            store
                .insert(&digest("tok"), None, expires_at)
                .expect("pre-insert");
            let found = auth.signed_in_admin("tok").expect("lookup").is_some();
            assert_eq!(found, valid, "expires_at {expires_at}");
            assert_eq!(
                rows(&store).len(),
                usize::from(valid),
                "expires_at {expires_at}"
            );
        }
    }

    #[test]
    fn sign_out_revokes_only_that_session() {
        let store = Fake::default();
        let a = auth_with(store.clone(), SEQUENTIAL);
        let b = auth_with(store.clone(), CONSTANT_FF);
        let token_a = a.sign_in("admin", "correct horse").expect("a").expect("a");
        let token_b = b.sign_in("admin", "correct horse").expect("b").expect("b");
        a.sign_out(&token_a).expect("sign out");
        assert!(a.signed_in_admin(&token_a).expect("lookup a").is_none());
        assert!(!rows(&store).contains_key(digest(&token_a).as_slice()));
        assert!(a.signed_in_admin(&token_b).expect("lookup b").is_some());
    }

    #[test]
    fn admin_hash_validation() {
        let hash = hash_password("pw", &[7; 16]).expect("hash");
        assert!(hash.as_str().starts_with("$argon2id$"), "{}", hash.as_str());
        assert!(
            hash.as_str().contains("BwcHBwcHBwcHBwcHBwcHBw"),
            "{}",
            hash.as_str()
        );
        let hash = PasswordHash::new(hash.as_str().to_owned()).expect("accepted");
        let admin = Admin::new(Username::new("admin".into()).expect("username"), hash);
        let auth = Auth::new(admin, Fake::default(), SEQUENTIAL, now);
        assert!(auth.sign_in("admin", "pw").expect("sign in").is_some());
        for bad in ["not-a-hash", ARGON2I_HASH, PBKDF2_HASH] {
            assert!(PasswordHash::new(bad.into()).is_err(), "{bad}");
        }
    }

    #[test]
    fn entropy_failure_is_error_without_insert() {
        let store = Fake::default();
        let auth = auth_with(store.clone(), failing);
        assert!(auth.sign_in("admin", "correct horse").is_err());
        assert!(rows(&store).is_empty());
    }

    #[test]
    fn sign_in_purges_expired_rows() {
        let (auth, store) = auth();
        store.insert(b"x", None, NOW).expect("x");
        store.insert(b"y", None, NOW + 5).expect("y");
        auth.sign_in("admin", "correct horse").expect("sign in");
        let left = rows(&store);
        assert!(!left.contains_key(b"x".as_slice()));
        assert!(left.contains_key(b"y".as_slice()));
        assert!(left.contains_key(TOKEN_DIGEST.as_slice()));
    }

    #[test]
    fn purge_failure_is_error_without_orphan_session() {
        let store = Fake {
            fail_purge: true,
            ..Fake::default()
        };
        let auth = auth_with(store.clone(), SEQUENTIAL);
        assert!(auth.sign_in("admin", "correct horse").is_err());
        assert!(rows(&store).is_empty());
    }

    #[test]
    fn admin_debug_output_omits_password_hash() {
        let hash = hash_password("correct horse", &[7; 16]).expect("hash");
        let raw = hash.as_str().to_owned();
        let admin = Admin::new(Username::new("admin".into()).expect("username"), hash);
        let debug = format!("{admin:?}");
        assert!(!debug.contains(&raw), "{debug}");
        assert!(debug.contains("admin"), "{debug}");
    }
}
