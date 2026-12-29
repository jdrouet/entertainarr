//! Sign-in and User management use cases. No I/O: entropy and the clock are injected.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

mod access_tokens;
mod downloads;
#[cfg(test)]
mod fakes;
mod imports;
mod library_scan;
mod lidarr_migration;
mod lost;
mod movies;
mod music;
mod radarr_migration;
mod releases;
mod schedule;
mod shows;
mod sonarr_migration;
mod watched;

use std::fmt;

use argon2::Argon2;
use argon2::password_hash::{
    self, PasswordHasher, PasswordVerifier,
    phc::{self, PasswordHash as PhcHash},
};
use sha2::{Digest, Sha256};

pub use access_tokens::{
    AccessToken, AccessTokenId, AccessTokenSecret, AccessTokenStore, AccessTokens,
    TOKEN_NAME_MAX_CHARS, TokenName,
};
pub use downloads::{Download, Downloads, Pause};
pub use imports::{
    DownloadedFile, EpisodeImports, Library, LibraryPath, TagReader, TrackTags, album_tracks,
    cover_art, main_video, track_stems,
};
pub use library_scan::{
    AnswerOutcome, Answers, ConfirmFolder, ConfirmedFolder, FileIssue, FolderOutcome, LibraryScan,
    LibraryScanStore, ListedFile, SavedShow, ScanRefusal, ScannedFolder, ShowFolder, ShowFolders,
    StoredEpisode, StoredShow, Suggestion, ToCheck,
};
pub use lidarr_migration::{
    LidarrAlbum, LidarrArtist, LidarrMigration, LidarrMigrationReport, LidarrMigrationStore,
    LidarrSource,
};
pub use lost::{LostDownloads, SentDownloadStore};
pub use movies::{
    Movie, MovieDownloads, MovieImports, MovieStatus, MovieStore, MovieSummary, MovieView,
    MovieWatching, Movies, Person, PersonStore, PersonSummary, follow_downloads, search_wanted,
};
pub use music::{
    Album, AlbumDownloads, AlbumImports, AlbumState, AlbumStore, Artist, ArtistStore,
    ArtistSummary, Artists, MusicBrainzId, MusicMetadata,
};
pub use radarr_migration::{
    RadarrMigration, RadarrMigrationReport, RadarrMigrationStore, RadarrMovie, RadarrSource,
};
pub use releases::{
    AddError, AlbumName, AlbumQuery, AlbumRules, AudioFormat, DownloadLink, EpisodeQuery, Indexer,
    InfoHash, MovieName, MovieQuery, Release, ReleaseRules, Resolution, ShowName, Torrent,
    TorrentClient, TorrentSource,
};
pub use schedule::{Job, Schedule, ScheduleStore};
pub use shows::{
    AirDate, CountryCode, Episode, EpisodeNumber, EpisodeStatus, LastSearch, Metadata,
    SearchOutcome, SeasonNumber, Show, ShowStore, ShowSummary, ShowsByYear, Subscribed,
    Subscriptions, TmdbId, TvdbId, TvdbLookup, WantedEpisodes,
};
pub use sonarr_migration::{
    MigrationRequest, NotMigrated, PathMapping, SonarrFile, SonarrMigration, SonarrMigrationReport,
    SonarrMigrationStore, SonarrShow, SonarrSource, library_file,
};
pub use watched::{EpisodeView, WatchedStore, Watching};

/// Sessions last 30 days from sign-in; expiry does not slide.
pub const SESSION_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// Seconds between the import passes of [`follow_downloads`].
pub const IMPORT_INTERVAL_SECS: u64 = 300;

/// Seconds between Show metadata refreshes.
pub const REFRESH_INTERVAL_SECS: u64 = 86400;

/// Why a core use case failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A username is empty.
    #[error("username must not be empty")]
    EmptyUsername,
    /// A new User's password is empty.
    #[error("password must not be empty")]
    EmptyPassword,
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
    /// No User has this id.
    #[error("unknown user")]
    UnknownUser,
    /// The caller is not the Admin.
    #[error("only the Admin may do this")]
    Forbidden,
    /// The session or user store failed.
    #[error("store failed")]
    Store,
    /// The entropy source failed.
    #[error("no entropy available")]
    Entropy,
    /// A Show search is empty.
    #[error("search must not be empty")]
    EmptyQuery,
    /// The metadata source has no Show with this id.
    #[error("unknown Show")]
    UnknownShow,
    /// The metadata source has no Movie with this id.
    #[error("unknown Movie")]
    UnknownMovie,
    /// The metadata source has no Person with this id.
    #[error("unknown Person")]
    UnknownPerson,
    /// No Artist has this id: the source has none, or none is subscribed.
    #[error("unknown Artist")]
    UnknownArtist,
    /// The metadata source failed.
    #[error("metadata source failed")]
    Metadata,
    /// The indexer failed.
    #[error("indexer failed")]
    Indexer,
    /// The torrent client failed.
    #[error("torrent client failed")]
    TorrentClient,
    /// The Library could not be written; the message names no path.
    #[error("Library write failed: {0}")]
    Library(String),
    /// The system clock is outside the supported date range.
    #[error("system clock out of range")]
    Clock,
    /// The Show has no such Episode.
    #[error("unknown Episode")]
    UnknownEpisode,
    /// The Episode has not aired or is a special, or the Movie is not released.
    #[error("cannot be marked as Watched")]
    NotMarkable,
    /// The Admin is not a User and has no Watched marks.
    #[error("only a User has Watched marks")]
    NotAUser,
    /// sonarr's URL or API key is unusable.
    #[error("sonarr needs an http(s) URL with a host and an API key")]
    InvalidSonarr,
    /// sonarr refused the API key.
    #[error("sonarr refused the API key")]
    SonarrRefused,
    /// sonarr failed or answered something unreadable.
    #[error("sonarr failed")]
    Sonarr,
    /// The Admin's path mapping is not two plain absolute paths.
    #[error("a path mapping needs two absolute paths without ..")]
    PathMapping,
    /// radarr's URL or API key is unusable.
    #[error("radarr needs an http(s) URL with a host and an API key")]
    InvalidRadarr,
    /// radarr refused the API key.
    #[error("radarr refused the API key")]
    RadarrRefused,
    /// radarr failed or answered something unreadable.
    #[error("radarr failed")]
    Radarr,
    /// lidarr's URL or API key is unusable.
    #[error("lidarr needs an http(s) URL with a host and an API key")]
    InvalidLidarr,
    /// lidarr refused the API key.
    #[error("lidarr refused the API key")]
    LidarrRefused,
    /// lidarr failed or answered something unreadable.
    #[error("lidarr failed")]
    Lidarr,
    /// An access token name is empty after trimming.
    #[error("token name must not be empty")]
    EmptyTokenName,
    /// An access token name is longer than [`TOKEN_NAME_MAX_CHARS`] characters.
    #[error("token name must be at most 100 characters")]
    TokenNameTooLong,
    /// The Admin is not a User and has no access tokens.
    #[error("only a User has access tokens")]
    AdminHasNoAccessTokens,
    /// The User has no access token with this id.
    #[error("unknown access token")]
    UnknownAccessToken,
    /// A Library scan, a preview or a confirmation was refused.
    #[error("{0}")]
    ScanRefused(ScanRefusal),
    /// A preview was refused because of one Show folder.
    #[error("{refusal}")]
    FolderRefused {
        folder: String,
        refusal: ScanRefusal,
    },
}

/// Persistence port for sessions, keyed by the SHA-256 of the token.
pub trait SessionStore: Send + Sync + 'static {
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn insert(
        &self,
        token_hash: &[u8],
        user: Option<UserId>,
        expires_at: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Returns `None` for an unknown session or one whose User was removed.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn find(
        &self,
        token_hash: &[u8],
    ) -> impl Future<Output = Result<Option<Session>, Error>> + Send;
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn delete(&self, token_hash: &[u8]) -> impl Future<Output = Result<(), Error>> + Send;
    /// Removes sessions whose `expires_at <= now`.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn delete_expired(&self, now: i64) -> impl Future<Output = Result<(), Error>> + Send;
}

/// Persistence port for Users. Usernames are unique by [`Username::key`].
pub trait UserStore: Send + Sync + 'static {
    /// # Errors
    /// Returns [`Error::UsernameTaken`] if the key exists, or an error if the store fails.
    fn insert_user(
        &self,
        username: &Username,
        hash: &PasswordHash,
    ) -> impl Future<Output = Result<UserId, Error>> + Send;
    /// Finds a User by username key.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn find_user(
        &self,
        username: &Username,
    ) -> impl Future<Output = Result<Option<(User, PasswordHash)>, Error>> + Send;
    /// Lists Users ordered by username key, then id.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn list_users(&self) -> impl Future<Output = Result<Vec<User>, Error>> + Send;
    /// Returns `false` for an unknown id. The User's sessions, access tokens and Watched marks are removed with them.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn delete_user(&self, id: UserId) -> impl Future<Output = Result<bool, Error>> + Send;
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

/// Who a session belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    Admin(Username),
    User(User),
}

impl Principal {
    #[must_use]
    pub fn username(&self) -> &str {
        match self {
            Self::Admin(username) => username.as_str(),
            Self::User(user) => user.username.as_str(),
        }
    }

    #[must_use]
    pub fn is_admin(&self) -> bool {
        matches!(self, Self::Admin(_))
    }

    /// Only the Admin manages Users and runs a sonarr Migration.
    ///
    /// # Errors
    /// Returns [`Error::Forbidden`] for a User.
    pub fn authorize_admin(&self) -> Result<(), Error> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(Error::Forbidden)
        }
    }
}

impl Username {
    /// # Errors
    /// Returns an error if `username` is empty.
    pub fn new(username: String) -> Result<Self, Error> {
        if username.is_empty() {
            return Err(Error::EmptyUsername);
        }
        Ok(Self(username))
    }

    /// A User's username: surrounding whitespace (`str::trim`) removed, then [`Username::new`].
    /// The Admin's configured name is not trimmed.
    ///
    /// # Errors
    /// Returns an error if `username` is empty after trimming.
    pub fn trimmed(username: &str) -> Result<Self, Error> {
        Self::new(username.trim().to_owned())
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

// Verified for unknown or blank names so every non-Admin attempt does the same verify work:
// same count, same argon2 parameters as `hash_password`.
const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$TQFvhs0VreGi2Q/3yBYxGQ$+HFl9kYYeQLToC/sM0FKVoJ/AnNTgjcIdjOZ1HekMdA";

fn verifies(password: &str, phc: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), phc)
        .is_ok()
}

#[derive(Debug)]
pub struct Auth<S> {
    admin: Admin,
    store: S,
    fill_random: FillRandom,
    now: fn() -> i64,
}

impl<S: SessionStore + UserStore> Auth<S> {
    /// `fill_random` supplies entropy and `now` the unix time in seconds.
    #[must_use]
    pub fn new(admin: Admin, store: S, fill_random: FillRandom, now: fn() -> i64) -> Self {
        Self {
            admin,
            store,
            fill_random,
            now,
        }
    }

    /// The User a non-Admin name refers to, and the hash its password must be verified against:
    /// that User's hash, or `DUMMY_HASH` for an unknown or blank name, so every path verifies once.
    async fn user_side(&self, username: &str) -> Result<(Option<UserId>, String), Error> {
        let Ok(username) = Username::trimmed(username) else {
            return Ok((None, DUMMY_HASH.to_owned()));
        };
        Ok(match self.store.find_user(&username).await? {
            Some((user, hash)) => (Some(user.id), hash.0),
            None => (None, DUMMY_HASH.to_owned()),
        })
    }

    /// Returns the new session token, or `None` for wrong credentials.
    ///
    /// # Errors
    /// Returns an error if entropy or the session store fails; no session is created.
    pub async fn sign_in(&self, username: &str, password: &str) -> Result<Option<String>, Error> {
        // The Admin hash is always verified; any other name also verifies one User-side hash.
        let admin_ok = verifies(password, self.admin.password_hash.as_str())
            && username == self.admin.username.as_str();
        let owner = if admin_ok {
            None
        } else {
            let (id, hash) = self.user_side(username).await?;
            let ok = verifies(password, &hash);
            match id {
                Some(id) if ok => Some(id),
                _ => return Ok(None),
            }
        };
        let token = new_token(self.fill_random)?;
        let now = (self.now)();
        // Purge first so a purge failure never leaves an orphan new session.
        self.store.delete_expired(now).await?;
        self.store
            .insert(&digest(&token), owner, now + SESSION_TTL_SECS)
            .await?;
        Ok(Some(token))
    }

    /// # Errors
    /// Returns an error if the session store fails.
    pub async fn signed_in(&self, token: &str) -> Result<Option<Principal>, Error> {
        let key = digest(token);
        match self.store.find(&key).await? {
            Some(session) if (self.now)() < session.expires_at => {
                Ok(Some(session.user.map_or_else(
                    || Principal::Admin(self.admin.username.clone()),
                    Principal::User,
                )))
            }
            Some(_) => {
                self.store.delete(&key).await?;
                Ok(None)
            }
            None => Ok(None),
        }
    }

    /// Creates a User with a trimmed username; the Admin's name is reserved ignoring case.
    ///
    /// # Errors
    /// `Forbidden` unless `by` is the Admin, `EmptyUsername`, `EmptyPassword`, `UsernameTaken`,
    /// or an entropy, hashing or store error; no User is created on error.
    pub async fn create_user(
        &self,
        by: &Principal,
        username: &str,
        password: &str,
    ) -> Result<User, Error> {
        by.authorize_admin()?;
        let name = Username::trimmed(username)?;
        if password.is_empty() {
            return Err(Error::EmptyPassword);
        }
        if name.key() == self.admin.username.key() {
            return Err(Error::UsernameTaken);
        }
        let mut salt = [0u8; 16];
        (self.fill_random)(&mut salt)?;
        let hash = hash_password(password, &salt)?;
        let id = self.store.insert_user(&name, &hash).await?;
        Ok(User { id, username: name })
    }

    /// # Errors
    /// `Forbidden` unless `by` is the Admin, or a store error.
    pub async fn list_users(&self, by: &Principal) -> Result<Vec<User>, Error> {
        by.authorize_admin()?;
        self.store.list_users().await
    }

    /// Removes a User; their sessions stop working at once.
    ///
    /// # Errors
    /// `Forbidden` unless `by` is the Admin, `UnknownUser`, or a store error.
    pub async fn remove_user(&self, by: &Principal, id: UserId) -> Result<(), Error> {
        by.authorize_admin()?;
        if self.store.delete_user(id).await? {
            Ok(())
        } else {
            Err(Error::UnknownUser)
        }
    }

    /// # Errors
    /// Returns an error if the session store fails.
    pub async fn sign_out(&self, token: &str) -> Result<(), Error> {
        self.store.delete(&digest(token)).await
    }
}

/// A fresh 256-bit token, hex-encoded.
fn new_token(fill_random: FillRandom) -> Result<String, Error> {
    let mut bytes = [0u8; 32];
    fill_random(&mut bytes)?;
    Ok(hex(&bytes))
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

/// Runs a future to completion in one poll; the in-memory fakes never return `Pending`.
#[cfg(test)]
pub(crate) fn block_on<F: Future>(f: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut f = std::pin::pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => unreachable!("in-memory fakes complete in one poll"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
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
        users: Arc<Mutex<Vec<(User, String)>>>,
        lookups: Arc<AtomicUsize>,
        fail_purge: bool,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl SessionStore for Fake {
        async fn insert(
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
        async fn find(&self, token_hash: &[u8]) -> Result<Option<Session>, Error> {
            let rows = self.rows.lock().expect("lock");
            let Some(&(expires_at, owner)) = rows.get(token_hash) else {
                return Ok(None);
            };
            let user = match owner {
                None => None,
                Some(id) => {
                    let users = self.users.lock().expect("lock");
                    match users.iter().find(|(u, _)| u.id == id) {
                        Some((u, _)) => Some(u.clone()),
                        None => return Ok(None),
                    }
                }
            };
            Ok(Some(Session { expires_at, user }))
        }
        async fn delete(&self, token_hash: &[u8]) -> Result<(), Error> {
            self.rows.lock().expect("lock").remove(token_hash);
            Ok(())
        }
        async fn delete_expired(&self, now: i64) -> Result<(), Error> {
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

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl UserStore for Fake {
        async fn insert_user(
            &self,
            username: &Username,
            hash: &PasswordHash,
        ) -> Result<UserId, Error> {
            let mut users = self.users.lock().expect("lock");
            let id = UserId::new(users.last().map_or(1, |(u, _)| u.id.get() + 1));
            let user = User {
                id,
                username: username.clone(),
            };
            users.push((user, hash.as_str().to_owned()));
            Ok(id)
        }
        async fn find_user(
            &self,
            username: &Username,
        ) -> Result<Option<(User, PasswordHash)>, Error> {
            self.lookups.fetch_add(1, Ordering::Relaxed);
            let users = self.users.lock().expect("lock");
            let Some((user, hash)) = users
                .iter()
                .find(|(u, _)| u.username.key() == username.key())
            else {
                return Ok(None);
            };
            Ok(Some((user.clone(), PasswordHash::new(hash.clone())?)))
        }
        async fn list_users(&self) -> Result<Vec<User>, Error> {
            let users = self.users.lock().expect("lock");
            Ok(users.iter().map(|(u, _)| u.clone()).collect())
        }
        async fn delete_user(&self, id: UserId) -> Result<bool, Error> {
            let mut users = self.users.lock().expect("lock");
            let before = users.len();
            users.retain(|(u, _)| u.id != id);
            Ok(users.len() < before)
        }
    }

    fn add_alice(store: &Fake) -> (User, String) {
        let username = Username::new("alice".into()).expect("username");
        let hash = hash_password("alice pw", &[9; 16]).expect("hash");
        let id = block_on(store.insert_user(&username, &hash)).expect("insert");
        (User { id, username }, hash.as_str().to_owned())
    }

    fn by_admin() -> Principal {
        Principal::Admin(Username::new("admin".into()).expect("username"))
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
        let token = block_on(auth.sign_in("admin", "correct horse")).expect("sign in");
        assert_eq!(token.as_deref(), Some(TOKEN));
        assert_eq!(
            rows(&store),
            HashMap::from([(TOKEN_DIGEST.to_vec(), NOW + SESSION_TTL_SECS)])
        );
    }

    #[test]
    fn wrong_credentials_get_no_session() {
        for (user, pass) in [
            ("admin", "wrong"),
            ("eve", "correct horse"),
            ("", ""),
            (" admin ", "correct horse"),
            ("Admin", "correct horse"),
        ] {
            let (auth, store) = auth();
            assert_eq!(
                block_on(auth.sign_in(user, pass)).expect("sign in"),
                None,
                "{user}"
            );
            assert!(rows(&store).is_empty(), "{user}");
        }
    }

    #[test]
    fn token_identifies_admin() {
        let (auth, _) = auth();
        let token = block_on(auth.sign_in("admin", "correct horse"))
            .expect("sign in")
            .expect("token");
        let admin = Principal::Admin(Username::new("admin".into()).expect("username"));
        assert_eq!(
            block_on(auth.signed_in(&token)).expect("lookup"),
            Some(admin)
        );
        assert!(
            block_on(auth.signed_in("deadbeef"))
                .expect("lookup")
                .is_none()
        );
    }

    #[test]
    fn user_session_identifies_the_user() {
        let (auth, store) = auth();
        let (alice, _) = add_alice(&store);
        block_on(store.insert(&digest("tok"), Some(alice.id), NOW + 1)).expect("pre-insert");
        let principal = block_on(auth.signed_in("tok")).expect("lookup");
        assert_eq!(principal, Some(Principal::User(alice)));
        assert!(!principal.expect("principal").is_admin());
    }

    #[test]
    fn user_signs_in_ignoring_case_and_surrounding_spaces() {
        for name in ["alice", "ALICE", "  alice  ", "\talice\n"] {
            let (auth, store) = auth();
            let (alice, _) = add_alice(&store);
            let token = block_on(auth.sign_in(name, "alice pw")).expect("sign in");
            let token = token.expect("a session");
            let owner = store.rows.lock().expect("lock")[digest(&token).as_slice()].1;
            assert_eq!(owner, Some(alice.id), "{name:?}");
            let principal = block_on(auth.signed_in(&token)).expect("lookup");
            assert_eq!(principal, Some(Principal::User(alice)), "{name:?}");
        }
    }

    #[test]
    fn user_wrong_password_or_unknown_name_gets_no_session() {
        for (user, pass) in [
            ("alice", "wrong"),
            ("bob", "alice pw"),
            ("al ice", "alice pw"),
            ("   ", "alice pw"),
            ("", "alice pw"),
        ] {
            let (auth, store) = auth();
            add_alice(&store);
            assert_eq!(
                block_on(auth.sign_in(user, pass)).expect("sign in"),
                None,
                "{user:?}"
            );
            assert!(rows(&store).is_empty(), "{user:?}");
        }
    }

    #[test]
    fn admin_password_does_not_sign_in_a_user_name() {
        let (auth, store) = auth();
        add_alice(&store);
        assert_eq!(
            block_on(auth.sign_in("alice", "correct horse")).expect("sign in"),
            None
        );
    }

    #[test]
    fn user_side_picks_the_hash_to_verify() {
        let (auth, store) = auth();
        let (alice, alice_hash) = add_alice(&store);
        assert_eq!(
            block_on(auth.user_side("ALICE")).expect("user side"),
            (Some(alice.id), alice_hash)
        );
        let dummy = (None, DUMMY_HASH.to_owned());
        assert_eq!(block_on(auth.user_side("bob")).expect("user side"), dummy);
        let before = store.lookups.load(Ordering::Relaxed);
        assert_eq!(block_on(auth.user_side("   ")).expect("user side"), dummy);
        assert_eq!(block_on(auth.user_side("")).expect("user side"), dummy);
        assert_eq!(store.lookups.load(Ordering::Relaxed), before);
    }

    #[test]
    fn dummy_hash_has_the_costs_of_new_hashes() {
        let fresh = hash_password("x", &[0; 16]).expect("hash");
        let fresh = PhcHash::new(fresh.as_str()).expect("fresh");
        let dummy = PhcHash::new(DUMMY_HASH).expect("dummy");
        assert_eq!(dummy.algorithm, fresh.algorithm);
        assert_eq!(dummy.version, fresh.version);
        assert_eq!(dummy.params.to_string(), fresh.params.to_string());
        assert_eq!(dummy.hash.map(|h| h.len()), fresh.hash.map(|h| h.len()));
    }

    #[test]
    fn username_trimmed_drops_only_surrounding_whitespace() {
        let trimmed = |s: &str| Username::trimmed(s).expect("username");
        assert_eq!(trimmed("  alice  ").as_str(), "alice");
        assert_eq!(trimmed("\tal ice\n").as_str(), "al ice");
        for blank in ["", " \t\n "] {
            assert!(matches!(
                Username::trimmed(blank),
                Err(Error::EmptyUsername)
            ));
        }
        let admin = Username::new(" admin ".into()).expect("username");
        assert_eq!(admin.as_str(), " admin ");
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
            block_on(store.insert(&digest("tok"), None, expires_at)).expect("pre-insert");
            let found = block_on(auth.signed_in("tok")).expect("lookup").is_some();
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
        let token_a = block_on(a.sign_in("admin", "correct horse"))
            .expect("a")
            .expect("a");
        let token_b = block_on(b.sign_in("admin", "correct horse"))
            .expect("b")
            .expect("b");
        block_on(a.sign_out(&token_a)).expect("sign out");
        assert!(block_on(a.signed_in(&token_a)).expect("lookup a").is_none());
        assert!(!rows(&store).contains_key(digest(&token_a).as_slice()));
        assert!(block_on(a.signed_in(&token_b)).expect("lookup b").is_some());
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
        assert!(
            block_on(auth.sign_in("admin", "pw"))
                .expect("sign in")
                .is_some()
        );
        for bad in ["not-a-hash", ARGON2I_HASH, PBKDF2_HASH] {
            assert!(PasswordHash::new(bad.into()).is_err(), "{bad}");
        }
    }

    #[test]
    fn entropy_failure_is_error_without_insert() {
        let store = Fake::default();
        let auth = auth_with(store.clone(), failing);
        assert!(block_on(auth.sign_in("admin", "correct horse")).is_err());
        assert!(rows(&store).is_empty());
    }

    #[test]
    fn sign_in_purges_expired_rows() {
        let (auth, store) = auth();
        block_on(store.insert(b"x", None, NOW)).expect("x");
        block_on(store.insert(b"y", None, NOW + 5)).expect("y");
        block_on(auth.sign_in("admin", "correct horse")).expect("sign in");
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
        assert!(block_on(auth.sign_in("admin", "correct horse")).is_err());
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

    #[test]
    fn admin_creates_a_user_who_can_sign_in() {
        let (auth, store) = auth();
        let bob = block_on(auth.create_user(&by_admin(), "  Bob  ", "bob pw")).expect("create");
        assert_eq!(bob.username.as_str(), "Bob");
        let listed = block_on(auth.list_users(&by_admin())).expect("list");
        assert_eq!(listed, std::slice::from_ref(&bob));
        let token = block_on(auth.sign_in("bob", "bob pw")).expect("sign in");
        let token = token.expect("a session");
        assert_eq!(
            block_on(auth.signed_in(&token)).expect("lookup"),
            Some(Principal::User(bob))
        );
        assert_eq!(store.users.lock().expect("lock").len(), 1);
    }

    #[test]
    fn admin_username_is_reserved_ignoring_case() {
        for name in ["admin", "ADMIN", " Admin "] {
            let (auth, store) = auth();
            let err = block_on(auth.create_user(&by_admin(), name, "pw"));
            assert!(matches!(err, Err(Error::UsernameTaken)), "{name:?}");
            assert!(store.users.lock().expect("lock").is_empty(), "{name:?}");
        }
    }

    #[test]
    fn blank_username_or_empty_password_is_refused() {
        let (auth, store) = auth();
        for name in ["", " \t "] {
            let err = block_on(auth.create_user(&by_admin(), name, "pw"));
            assert!(matches!(err, Err(Error::EmptyUsername)), "{name:?}");
        }
        let err = block_on(auth.create_user(&by_admin(), "carol", ""));
        assert!(matches!(err, Err(Error::EmptyPassword)));
        assert!(store.users.lock().expect("lock").is_empty());
        assert_eq!(
            Error::EmptyUsername.to_string(),
            "username must not be empty"
        );
    }

    #[test]
    fn user_cannot_create_or_list_users() {
        let (auth, store) = auth();
        let (alice, _) = add_alice(&store);
        let by = Principal::User(alice);
        assert!(matches!(
            block_on(auth.create_user(&by, "", "")),
            Err(Error::Forbidden)
        ));
        assert!(matches!(
            block_on(auth.list_users(&by)),
            Err(Error::Forbidden)
        ));
        assert_eq!(store.users.lock().expect("lock").len(), 1);
    }

    #[test]
    fn removing_user_ends_sessions_and_sign_in() {
        let (auth, store) = auth();
        let (alice, _) = add_alice(&store);
        let token = block_on(auth.sign_in("alice", "alice pw"))
            .expect("sign in")
            .expect("a session");
        block_on(auth.remove_user(&by_admin(), alice.id)).expect("remove");
        assert_eq!(block_on(auth.signed_in(&token)).expect("lookup"), None);
        assert_eq!(
            block_on(auth.sign_in("alice", "alice pw")).expect("sign in"),
            None
        );
    }

    #[test]
    fn user_cannot_remove_users() {
        let (auth, store) = auth();
        let (alice, _) = add_alice(&store);
        let err = block_on(auth.remove_user(&Principal::User(alice.clone()), alice.id));
        assert!(matches!(err, Err(Error::Forbidden)));
        assert!(
            block_on(auth.sign_in("alice", "alice pw"))
                .expect("sign in")
                .is_some()
        );
    }

    #[test]
    fn removing_unknown_user_is_error() {
        let (auth, _) = auth();
        let err = block_on(auth.remove_user(&by_admin(), UserId::new(42)));
        assert!(matches!(err, Err(Error::UnknownUser)));
    }

    #[test]
    fn entropy_failure_creates_no_user() {
        let store = Fake::default();
        let auth = auth_with(store.clone(), failing);
        let err = block_on(auth.create_user(&by_admin(), "carol", "pw"));
        assert!(matches!(err, Err(Error::Entropy)));
        assert!(store.users.lock().expect("lock").is_empty());
    }
}
