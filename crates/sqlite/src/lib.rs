//! SQLite adapter for the core session, user, access token, Show, sonarr Migration, Library scan, Movie, Person, Artist, Watched, schedule and sent download ports.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::path::Path;

use entertainarr_core::{
    AccessToken, AccessTokenId, AccessTokenStore, AirDate, Album, AlbumState, AlbumStore, Artist,
    ArtistStore, ArtistSummary, CountryCode, Episode, EpisodeNumber, Error as CoreError, InfoHash,
    Job, LastSearch, LibraryScanStore, LidarrMigrationStore, Movie, MovieStore, MovieSummary,
    MusicBrainzId, PasswordHash, PersonStore, RadarrMigrationStore, SavedShow, ScheduleStore,
    SearchOutcome, SeasonNumber, SentDownloadStore, Session, SessionStore, Show, ShowStore,
    ShowSummary, SonarrMigrationStore, StoredShow, TmdbId, TokenName, User, UserId, UserStore,
    Username, WantedEpisodes, WatchedStore,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{AssertSqlSafe, SqlitePool};

/// The database could not be opened or its schema migrated.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Error(#[from] sqlx::Error);

/// Clones share one connection pool.
#[derive(Clone, Debug)]
pub struct Sqlite {
    pool: SqlitePool,
}

impl Sqlite {
    /// Opens the database at `path`, applying any pending schema migrations.
    ///
    /// # Errors
    /// Returns an error if the file cannot be opened or a migration fails.
    pub async fn open(path: &Path) -> Result<Self, Error> {
        // On for every pooled connection; the session cascade depends on it.
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new().connect_with(opts).await?;
        sqlx::migrate!()
            .run(&pool)
            .await
            .map_err(sqlx::Error::from)?;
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

impl AccessTokenStore for Sqlite {
    async fn insert_access_token(
        &self,
        user: UserId,
        name: &TokenName,
        token_hash: &[u8],
        created_at: i64,
    ) -> Result<AccessTokenId, CoreError> {
        sqlx::query(
            "INSERT INTO access_tokens (user_id, name, token_hash, created_at) \
             VALUES (?1, ?2, ?3, ?4)",
        )
        .bind(user.get())
        .bind(name.as_str())
        .bind(token_hash)
        .bind(created_at)
        .execute(&self.pool)
        .await
        .map(|result| AccessTokenId::new(result.last_insert_rowid()))
        .map_err(|_| CoreError::Store)
    }

    async fn access_tokens(&self, user: UserId) -> Result<Vec<AccessToken>, CoreError> {
        let rows: Vec<(i64, String, i64)> = sqlx::query_as(
            "SELECT id, name, created_at FROM access_tokens WHERE user_id = ?1 \
             ORDER BY created_at, id",
        )
        .bind(user.get())
        .fetch_all(&self.pool)
        .await
        .map_err(|_| CoreError::Store)?;
        rows.into_iter()
            .map(|(id, name, created_at)| {
                Ok(AccessToken {
                    id: AccessTokenId::new(id),
                    name: TokenName::new(&name).map_err(|_| CoreError::Store)?,
                    created_at,
                })
            })
            .collect()
    }

    async fn delete_access_token(
        &self,
        user: UserId,
        id: AccessTokenId,
    ) -> Result<bool, CoreError> {
        sqlx::query("DELETE FROM access_tokens WHERE id = ?1 AND user_id = ?2")
            .bind(id.get())
            .bind(user.get())
            .execute(&self.pool)
            .await
            .map(|result| result.rows_affected() > 0)
            .map_err(|_| CoreError::Store)
    }

    async fn find_access_token(&self, token_hash: &[u8]) -> Result<Option<User>, CoreError> {
        let row: Option<(i64, String)> = sqlx::query_as(
            "SELECT u.id, u.username FROM access_tokens t \
             JOIN users u ON u.id = t.user_id WHERE t.token_hash = ?1",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| CoreError::Store)?;
        row.map(|(id, name)| user_from(id, name)).transpose()
    }
}

impl ShowStore for Sqlite {
    async fn insert_show(&self, show: &Show) -> Result<bool, CoreError> {
        // IMMEDIATE takes the write lock at BEGIN: SQLite skips the busy handler when a
        // read transaction upgrades to a write while another connection writes.
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        let summary = &show.summary;
        if !insert_summary(&mut tx, summary).await? {
            return Ok(false);
        }
        for episode in &show.episodes {
            sqlx::query(
                "INSERT INTO episodes (show_id, season, number, title, air_date) \
                 VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(show_id, season, number) DO NOTHING",
            )
            .bind(i64::from(summary.id.get()))
            .bind(i64::from(episode.season.get()))
            .bind(i64::from(episode.number.get()))
            .bind(&episode.title)
            .bind(episode.air_date.map(|date| date.to_string()))
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        }
        tx.commit().await.map_err(store_err)?;
        Ok(true)
    }

    async fn update_episodes(&self, id: TmdbId, episodes: &[Episode]) -> Result<bool, CoreError> {
        let id = i64::from(id.get());
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        let stored: Option<i64> = sqlx::query_scalar("SELECT 1 FROM shows WHERE tmdb_id = ?1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(store_err)?;
        if stored.is_none() {
            return Ok(false);
        }
        for episode in episodes {
            upsert_episode(&mut tx, id, episode).await?;
        }
        tx.commit().await.map_err(store_err)?;
        Ok(true)
    }

    async fn list_shows(&self) -> Result<Vec<ShowSummary>, CoreError> {
        let rows: Vec<ShowRow> = sqlx::query_as(
            "SELECT tmdb_id, title, first_air_date, poster_url, origin_country \
                 FROM shows ORDER BY title, tmdb_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(id, title, first_air_date, poster_url, origin_country)| {
                Ok(ShowSummary {
                    id: TmdbId::new(narrow(id)?).ok_or(CoreError::Store)?,
                    title,
                    first_air_date: air_date(first_air_date)?,
                    poster_url,
                    origin_country: origin_country
                        .map(|code| CountryCode::parse(&code).ok_or(CoreError::Store))
                        .transpose()?,
                })
            })
            .collect()
    }

    async fn show_episodes(&self, id: TmdbId) -> Result<Option<Vec<(Episode, bool)>>, CoreError> {
        let id = i64::from(id.get());
        let mut tx = self.pool.begin().await.map_err(store_err)?;
        let stored: Option<i64> = sqlx::query_scalar("SELECT 1 FROM shows WHERE tmdb_id = ?1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(store_err)?;
        if stored.is_none() {
            return Ok(None);
        }
        let rows: Vec<(i64, i64, String, Option<String>, i64)> = sqlx::query_as(
            "SELECT season, number, title, air_date, in_library FROM episodes \
             WHERE show_id = ?1 ORDER BY season, number",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(season, number, title, date, in_library)| {
                let episode = Episode {
                    season: SeasonNumber::new(narrow(season)?),
                    number: EpisodeNumber::new(narrow(number)?),
                    title,
                    air_date: air_date(date)?,
                };
                match in_library {
                    0 => Ok((episode, false)),
                    1 => Ok((episode, true)),
                    _ => Err(CoreError::Store),
                }
            })
            .collect::<Result<_, _>>()
            .map(Some)
    }

    async fn wanted_episodes(&self, id: TmdbId) -> Result<Option<WantedEpisodes>, CoreError> {
        stored_wanted(&self.pool, id).await
    }

    async fn set_wanted_episodes(
        &self,
        id: TmdbId,
        wanted: WantedEpisodes,
    ) -> Result<bool, CoreError> {
        let from = match wanted {
            WantedEpisodes::Everything => None,
            WantedEpisodes::AiringFrom(from) => Some(from.to_string()),
        };
        sqlx::query(
            "UPDATE shows \
             SET wanted_from = CASE WHEN ?2 IS NULL THEN NULL ELSE COALESCE(wanted_from, ?2) END \
             WHERE tmdb_id = ?1",
        )
        .bind(i64::from(id.get()))
        .bind(from)
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() > 0)
        .map_err(store_err)
    }

    async fn delete_show(&self, id: TmdbId) -> Result<bool, CoreError> {
        sqlx::query("DELETE FROM shows WHERE tmdb_id = ?1")
            .bind(i64::from(id.get()))
            .execute(&self.pool)
            .await
            .map(|result| result.rows_affected() > 0)
            .map_err(store_err)
    }

    async fn searches(
        &self,
        id: TmdbId,
    ) -> Result<Vec<(SeasonNumber, EpisodeNumber, LastSearch)>, CoreError> {
        let rows: Vec<SearchRow> = sqlx::query_as(
            "SELECT season, number, searched_at, search_failed, torrent_hash, import_error FROM episodes \
             WHERE show_id = ?1 AND searched_at IS NOT NULL ORDER BY season, number",
        )
        .bind(i64::from(id.get()))
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(season, number, at, failed, hash, import_error)| {
                let outcome = match (hash, failed) {
                    (Some(hash), 0) => {
                        SearchOutcome::Sent(InfoHash::parse(&hash).ok_or(CoreError::Store)?)
                    }
                    (None, 0) => SearchOutcome::NotFound,
                    (None, 1) => SearchOutcome::Failed,
                    _ => return Err(CoreError::Store),
                };
                Ok((
                    SeasonNumber::new(narrow(season)?),
                    EpisodeNumber::new(narrow(number)?),
                    LastSearch {
                        at,
                        outcome,
                        import_error,
                    },
                ))
            })
            .collect()
    }

    async fn record_search(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        search: &LastSearch,
    ) -> Result<(), CoreError> {
        let failed = match search.outcome {
            SearchOutcome::NotFound => 0,
            SearchOutcome::Failed => 1,
            SearchOutcome::Sent(_) => return Err(CoreError::Store),
        };
        sqlx::query(
            "UPDATE episodes SET searched_at = ?1, search_failed = ?2 \
             WHERE show_id = ?3 AND season = ?4 AND number = ?5 AND torrent_hash IS NULL",
        )
        .bind(search.at)
        .bind(failed)
        .bind(i64::from(id.get()))
        .bind(i64::from(season.get()))
        .bind(i64::from(number.get()))
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_err)
    }

    async fn claim_download(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
        at: i64,
    ) -> Result<bool, CoreError> {
        sqlx::query(
            "UPDATE episodes SET torrent_hash = ?1, searched_at = ?2, search_failed = 0, \
             import_error = NULL, missing_since = NULL \
             WHERE show_id = ?3 AND season = ?4 AND number = ?5 AND torrent_hash IS NULL \
             AND in_library = 0 \
             AND NOT EXISTS (SELECT 1 FROM shows \
                             WHERE shows.tmdb_id = episodes.show_id \
                               AND episodes.air_date < shows.wanted_from)",
        )
        .bind(hash.as_str())
        .bind(at)
        .bind(i64::from(id.get()))
        .bind(i64::from(season.get()))
        .bind(i64::from(number.get()))
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(store_err)
    }

    async fn release_download(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
        at: i64,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE episodes SET torrent_hash = NULL, search_failed = 1, searched_at = ?1, \
             import_error = NULL, missing_since = NULL \
             WHERE show_id = ?2 AND season = ?3 AND number = ?4 AND torrent_hash = ?5 \
             AND in_library = 0",
        )
        .bind(at)
        .bind(i64::from(id.get()))
        .bind(i64::from(season.get()))
        .bind(i64::from(number.get()))
        .bind(hash.as_str())
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_err)
    }

    async fn mark_imported(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
    ) -> Result<bool, CoreError> {
        sqlx::query(
            "UPDATE episodes SET in_library = 1, import_error = NULL \
             WHERE show_id = ?1 AND season = ?2 AND number = ?3 AND torrent_hash = ?4 \
             AND in_library = 0",
        )
        .bind(i64::from(id.get()))
        .bind(i64::from(season.get()))
        .bind(i64::from(number.get()))
        .bind(hash.as_str())
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() > 0)
        .map_err(store_err)
    }

    async fn record_import_failure(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
        error: &str,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE episodes SET import_error = ?1 \
             WHERE show_id = ?2 AND season = ?3 AND number = ?4 AND torrent_hash = ?5 \
             AND in_library = 0",
        )
        .bind(error)
        .bind(i64::from(id.get()))
        .bind(i64::from(season.get()))
        .bind(i64::from(number.get()))
        .bind(hash.as_str())
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_err)
    }
}

impl SonarrMigrationStore for Sqlite {
    async fn migrate_show(
        &self,
        show: &Show,
        files: &[(SeasonNumber, EpisodeNumber, String)],
    ) -> Result<(), CoreError> {
        let id = i64::from(show.summary.id.get());
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        insert_summary(&mut tx, &show.summary).await?;
        add_files(&mut tx, id, show, files).await?;
        tx.commit().await.map_err(store_err)
    }
}

impl LibraryScanStore for Sqlite {
    async fn stored_show(&self, id: TmdbId) -> Result<Option<StoredShow>, CoreError> {
        let mut tx = self.pool.begin().await.map_err(store_err)?;
        let Some(wanted) = stored_wanted(&mut *tx, id).await? else {
            return Ok(None);
        };
        let rows: Vec<(i64, i64, Option<String>)> = sqlx::query_as(
            "SELECT season, number, library_path FROM episodes \
             WHERE show_id = ?1 AND in_library = 1",
        )
        .bind(i64::from(id.get()))
        .fetch_all(&mut *tx)
        .await
        .map_err(store_err)?;
        let library = rows
            .into_iter()
            .map(|(season, number, path)| {
                Ok((
                    SeasonNumber::new(narrow(season)?),
                    EpisodeNumber::new(narrow(number)?),
                    path,
                ))
            })
            .collect::<Result<_, CoreError>>()?;
        Ok(Some(StoredShow { wanted, library }))
    }

    async fn shows_with_files_under(&self, prefix: &str) -> Result<Vec<TmdbId>, CoreError> {
        // Not `LIKE`: it reads `%` and `_` as wildcards and ignores ASCII case.
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT DISTINCT show_id FROM episodes WHERE substr(library_path, 1, length(?1)) = ?1",
        )
        .bind(prefix)
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        ids.into_iter().map(tmdb_id).collect()
    }

    async fn save_scanned_show(
        &self,
        show: &Show,
        files: &[(SeasonNumber, EpisodeNumber, String)],
        wanted: Option<WantedEpisodes>,
    ) -> Result<Option<SavedShow>, CoreError> {
        let id = show.summary.id;
        let key = i64::from(id.get());
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        if let Some(wanted) = wanted {
            if insert_summary(&mut tx, &show.summary).await?
                && let WantedEpisodes::AiringFrom(from) = wanted
            {
                sqlx::query("UPDATE shows SET wanted_from = ?2 WHERE tmdb_id = ?1")
                    .bind(key)
                    .bind(from.to_string())
                    .execute(&mut *tx)
                    .await
                    .map_err(store_err)?;
            }
        } else if stored_wanted(&mut *tx, id).await?.is_none() {
            return Ok(None);
        }
        let added = add_files(&mut tx, key, show, files).await?;
        let wanted = stored_wanted(&mut *tx, id).await?.ok_or(CoreError::Store)?;
        tx.commit().await.map_err(store_err)?;
        Ok(Some(SavedShow { added, wanted }))
    }
}

/// `None` if the Show is not stored.
async fn stored_wanted(
    db: impl sqlx::SqliteExecutor<'_>,
    id: TmdbId,
) -> Result<Option<WantedEpisodes>, CoreError> {
    let stored: Option<Option<String>> =
        sqlx::query_scalar("SELECT wanted_from FROM shows WHERE tmdb_id = ?1")
            .bind(i64::from(id.get()))
            .fetch_optional(db)
            .await
            .map_err(store_err)?;
    stored
        .map(|text| {
            let from = air_date(text)?;
            Ok(from.map_or(WantedEpisodes::Everything, WantedEpisodes::AiringFrom))
        })
        .transpose()
}

/// Saves the Show's Episodes and returns how many the files put in the Library.
async fn add_files(
    tx: &mut sqlx::SqliteConnection,
    id: i64,
    show: &Show,
    files: &[(SeasonNumber, EpisodeNumber, String)],
) -> Result<usize, CoreError> {
    for episode in &show.episodes {
        upsert_episode(tx, id, episode).await?;
    }
    let mut added = 0;
    for (season, number, path) in files {
        // A path set by an earlier run, or an Import's NULL, is kept.
        let updated = sqlx::query(
            "UPDATE episodes SET in_library = 1, library_path = ?1 \
             WHERE show_id = ?2 AND season = ?3 AND number = ?4 AND in_library = 0",
        )
        .bind(path)
        .bind(id)
        .bind(i64::from(season.get()))
        .bind(i64::from(number.get()))
        .execute(&mut *tx)
        .await
        .map_err(store_err)?;
        added += usize::from(updated.rows_affected() > 0);
    }
    Ok(added)
}

impl RadarrMigrationStore for Sqlite {
    async fn migrate_movie(&self, movie: &Movie, path: Option<&str>) -> Result<(), CoreError> {
        let summary = &movie.summary;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        sqlx::query(INSERT_MOVIE)
            .bind(i64::from(summary.id.get()))
            .bind(&summary.title)
            .bind(summary.release_date.map(|date| date.to_string()))
            .bind(summary.poster_url.as_deref())
            .bind(movie.digital_release.map(|date| date.to_string()))
            .bind(movie.physical_release.map(|date| date.to_string()))
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        if let Some(path) = path {
            // A path set by an earlier run, or an Import's NULL, is kept.
            sqlx::query(
                "UPDATE movies SET in_library = 1, library_path = ?1 \
                 WHERE tmdb_id = ?2 AND in_library = 0",
            )
            .bind(path)
            .bind(i64::from(summary.id.get()))
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        }
        tx.commit().await.map_err(store_err)
    }
}

async fn insert_summary(
    tx: &mut sqlx::SqliteConnection,
    summary: &ShowSummary,
) -> Result<bool, CoreError> {
    sqlx::query(
        "INSERT INTO shows (tmdb_id, title, first_air_date, poster_url, origin_country) \
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(tmdb_id) DO NOTHING",
    )
    .bind(i64::from(summary.id.get()))
    .bind(&summary.title)
    .bind(summary.first_air_date.map(|date| date.to_string()))
    .bind(summary.poster_url.as_deref())
    .bind(summary.origin_country.as_ref().map(CountryCode::as_str))
    .execute(&mut *tx)
    .await
    .map(|result| result.rows_affected() == 1)
    .map_err(store_err)
}

async fn upsert_episode(
    tx: &mut sqlx::SqliteConnection,
    show: i64,
    episode: &Episode,
) -> Result<(), CoreError> {
    sqlx::query(
        "INSERT INTO episodes (show_id, season, number, title, air_date) \
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(show_id, season, number) \
         DO UPDATE SET title = excluded.title, air_date = excluded.air_date",
    )
    .bind(show)
    .bind(i64::from(episode.season.get()))
    .bind(i64::from(episode.number.get()))
    .bind(&episode.title)
    .bind(episode.air_date.map(|date| date.to_string()))
    .execute(&mut *tx)
    .await
    .map(|_| ())
    .map_err(store_err)
}

impl MovieStore for Sqlite {
    async fn insert_movie(&self, movie: &Movie) -> Result<bool, CoreError> {
        let summary = &movie.summary;
        sqlx::query(INSERT_MOVIE)
            .bind(i64::from(summary.id.get()))
            .bind(&summary.title)
            .bind(summary.release_date.map(|date| date.to_string()))
            .bind(summary.poster_url.as_deref())
            .bind(movie.digital_release.map(|date| date.to_string()))
            .bind(movie.physical_release.map(|date| date.to_string()))
            .execute(&self.pool)
            .await
            .map(|result| result.rows_affected() == 1)
            .map_err(store_err)
    }

    async fn update_movie(&self, movie: &Movie) -> Result<bool, CoreError> {
        let summary = &movie.summary;
        sqlx::query(
            "UPDATE movies SET title = ?2, release_date = ?3, poster_url = ?4, \
             digital_release = ?5, physical_release = ?6 WHERE tmdb_id = ?1",
        )
        .bind(i64::from(summary.id.get()))
        .bind(&summary.title)
        .bind(summary.release_date.map(|date| date.to_string()))
        .bind(summary.poster_url.as_deref())
        .bind(movie.digital_release.map(|date| date.to_string()))
        .bind(movie.physical_release.map(|date| date.to_string()))
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(store_err)
    }

    async fn list_movies(&self) -> Result<Vec<Movie>, CoreError> {
        let rows: Vec<MovieRow> = sqlx::query_as(
            "SELECT tmdb_id, title, release_date, poster_url, digital_release, physical_release \
             FROM movies ORDER BY title, tmdb_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(id, title, release, poster_url, digital, physical)| {
                Ok(Movie {
                    summary: MovieSummary {
                        id: TmdbId::new(narrow(id)?).ok_or(CoreError::Store)?,
                        title,
                        release_date: air_date(release)?,
                        poster_url,
                    },
                    digital_release: air_date(digital)?,
                    physical_release: air_date(physical)?,
                })
            })
            .collect()
    }

    async fn movie_searches(&self) -> Result<Vec<(TmdbId, LastSearch)>, CoreError> {
        let rows: Vec<MovieSearchRow> = sqlx::query_as(
            "SELECT tmdb_id, searched_at, search_failed, torrent_hash, import_error FROM movies \
             WHERE searched_at IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(id, at, failed, hash, import_error)| {
                let outcome = match (hash, failed) {
                    (Some(hash), 0) => {
                        SearchOutcome::Sent(InfoHash::parse(&hash).ok_or(CoreError::Store)?)
                    }
                    (None, 0) => SearchOutcome::NotFound,
                    (None, 1) => SearchOutcome::Failed,
                    _ => return Err(CoreError::Store),
                };
                Ok((
                    TmdbId::new(narrow(id)?).ok_or(CoreError::Store)?,
                    LastSearch {
                        at,
                        outcome,
                        import_error,
                    },
                ))
            })
            .collect()
    }

    async fn record_movie_search(&self, id: TmdbId, search: &LastSearch) -> Result<(), CoreError> {
        let failed = match search.outcome {
            SearchOutcome::NotFound => 0,
            SearchOutcome::Failed => 1,
            SearchOutcome::Sent(_) => return Err(CoreError::Store),
        };
        sqlx::query(
            "UPDATE movies SET searched_at = ?1, search_failed = ?2 \
             WHERE tmdb_id = ?3 AND torrent_hash IS NULL",
        )
        .bind(search.at)
        .bind(failed)
        .bind(i64::from(id.get()))
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_err)
    }

    async fn claim_movie_download(
        &self,
        id: TmdbId,
        hash: &InfoHash,
        at: i64,
    ) -> Result<bool, CoreError> {
        sqlx::query(
            "UPDATE movies SET torrent_hash = ?1, searched_at = ?2, search_failed = 0, \
             import_error = NULL, missing_since = NULL \
             WHERE tmdb_id = ?3 AND torrent_hash IS NULL AND in_library = 0",
        )
        .bind(hash.as_str())
        .bind(at)
        .bind(i64::from(id.get()))
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(store_err)
    }

    async fn release_movie_download(
        &self,
        id: TmdbId,
        hash: &InfoHash,
        at: i64,
    ) -> Result<(), CoreError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        sqlx::query(
            "UPDATE movies SET torrent_hash = NULL, search_failed = 1, searched_at = ?1, \
             import_error = NULL, missing_since = NULL \
             WHERE tmdb_id = ?2 AND torrent_hash = ?3 AND in_library = 0",
        )
        .bind(at)
        .bind(i64::from(id.get()))
        .bind(hash.as_str())
        .execute(&mut *tx)
        .await
        .map_err(store_err)?;
        sqlx::query(SWEEP)
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        tx.commit().await.map_err(store_err)
    }

    async fn library_movies(&self) -> Result<Vec<TmdbId>, CoreError> {
        let ids: Vec<i64> = sqlx::query_scalar("SELECT tmdb_id FROM movies WHERE in_library = 1")
            .fetch_all(&self.pool)
            .await
            .map_err(store_err)?;
        ids.into_iter()
            .map(|id| TmdbId::new(narrow(id)?).ok_or(CoreError::Store))
            .collect()
    }

    async fn mark_movie_imported(&self, id: TmdbId, hash: &InfoHash) -> Result<bool, CoreError> {
        sqlx::query(
            "UPDATE movies SET in_library = 1, import_error = NULL \
             WHERE tmdb_id = ?1 AND torrent_hash = ?2 AND in_library = 0",
        )
        .bind(i64::from(id.get()))
        .bind(hash.as_str())
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() > 0)
        .map_err(store_err)
    }

    async fn record_movie_import_failure(
        &self,
        id: TmdbId,
        hash: &InfoHash,
        error: &str,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE movies SET import_error = ?1 \
             WHERE tmdb_id = ?2 AND torrent_hash = ?3 AND in_library = 0",
        )
        .bind(error)
        .bind(i64::from(id.get()))
        .bind(hash.as_str())
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_err)
    }
}

impl PersonStore for Sqlite {
    async fn insert_person(
        &self,
        id: TmdbId,
        name: &str,
        profile_url: Option<&str>,
        movies: &[Movie],
    ) -> Result<bool, CoreError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        let created = sqlx::query(
            "INSERT INTO people (tmdb_id, name, profile_url) VALUES (?1, ?2, ?3) \
             ON CONFLICT(tmdb_id) DO NOTHING",
        )
        .bind(i64::from(id.get()))
        .bind(name)
        .bind(profile_url)
        .execute(&mut *tx)
        .await
        .map_err(store_err)?
        .rows_affected()
            == 1;
        if !created {
            return Ok(false);
        }
        cover(&mut tx, id, movies).await?;
        tx.commit().await.map_err(store_err)?;
        Ok(true)
    }

    async fn people(&self) -> Result<Vec<(TmdbId, Vec<TmdbId>)>, CoreError> {
        let rows: Vec<(i64, Option<i64>)> = sqlx::query_as(
            "SELECT p.tmdb_id, pm.movie_id FROM people p \
             LEFT JOIN person_movies pm ON pm.person_id = p.tmdb_id \
             ORDER BY p.tmdb_id, pm.movie_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        let mut people: Vec<(TmdbId, Vec<TmdbId>)> = Vec::new();
        for (person, movie) in rows {
            let person = tmdb_id(person)?;
            if people.last().is_none_or(|(last, _)| *last != person) {
                people.push((person, Vec::new()));
            }
            if let (Some(movie), Some((_, movies))) = (movie, people.last_mut()) {
                movies.push(tmdb_id(movie)?);
            }
        }
        Ok(people)
    }

    async fn cover_movies(&self, id: TmdbId, movies: &[Movie]) -> Result<bool, CoreError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        let stored: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM people WHERE tmdb_id = ?1)")
                .bind(i64::from(id.get()))
                .fetch_one(&mut *tx)
                .await
                .map_err(store_err)?;
        if !stored {
            return Ok(false);
        }
        cover(&mut tx, id, movies).await?;
        tx.commit().await.map_err(store_err)?;
        Ok(true)
    }

    async fn subscribed_people(&self) -> Result<Vec<(TmdbId, String)>, CoreError> {
        let rows: Vec<(i64, String)> =
            sqlx::query_as("SELECT tmdb_id, name FROM people ORDER BY name, tmdb_id")
                .fetch_all(&self.pool)
                .await
                .map_err(store_err)?;
        rows.into_iter()
            .map(|(id, name)| Ok((tmdb_id(id)?, name)))
            .collect()
    }

    async fn delete_person(&self, id: TmdbId) -> Result<bool, CoreError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        let removed = sqlx::query("DELETE FROM people WHERE tmdb_id = ?1")
            .bind(i64::from(id.get()))
            .execute(&mut *tx)
            .await
            .map_err(store_err)?
            .rows_affected()
            == 1;
        if !removed {
            return Ok(false);
        }
        sqlx::query(SWEEP)
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        tx.commit().await.map_err(store_err)?;
        Ok(true)
    }
}

const INSERT_MOVIE: &str = "INSERT INTO movies (tmdb_id, title, release_date, poster_url, \
     digital_release, physical_release) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
     ON CONFLICT(tmdb_id) DO UPDATE SET direct = 1 WHERE direct = 0";

// Movies no Subscription wants any more; In Library or sent ones stay.
const SWEEP: &str = "DELETE FROM movies WHERE direct = 0 AND in_library = 0 \
     AND torrent_hash IS NULL \
     AND NOT EXISTS (SELECT 1 FROM person_movies pm WHERE pm.movie_id = movies.tmdb_id)";

async fn cover(
    tx: &mut sqlx::SqliteConnection,
    person: TmdbId,
    movies: &[Movie],
) -> Result<(), CoreError> {
    for movie in movies {
        let summary = &movie.summary;
        sqlx::query(
            "INSERT INTO movies (tmdb_id, title, release_date, poster_url, digital_release, \
             physical_release, direct) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0) \
             ON CONFLICT(tmdb_id) DO NOTHING",
        )
        .bind(i64::from(summary.id.get()))
        .bind(&summary.title)
        .bind(summary.release_date.map(|date| date.to_string()))
        .bind(summary.poster_url.as_deref())
        .bind(movie.digital_release.map(|date| date.to_string()))
        .bind(movie.physical_release.map(|date| date.to_string()))
        .execute(&mut *tx)
        .await
        .map_err(store_err)?;
        sqlx::query(
            "INSERT INTO person_movies (person_id, movie_id) VALUES (?1, ?2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(i64::from(person.get()))
        .bind(i64::from(summary.id.get()))
        .execute(&mut *tx)
        .await
        .map_err(store_err)?;
    }
    Ok(())
}

type ArtistRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

async fn insert_artist_row(
    tx: &mut sqlx::SqliteConnection,
    summary: &ArtistSummary,
) -> Result<bool, CoreError> {
    sqlx::query(
        "INSERT INTO artists (mbid, name, kind, country, disambiguation) \
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(mbid) DO NOTHING",
    )
    .bind(summary.id.as_str())
    .bind(&summary.name)
    .bind(summary.kind.as_deref())
    .bind(summary.country.as_ref().map(CountryCode::as_str))
    .bind(summary.disambiguation.as_deref())
    .execute(&mut *tx)
    .await
    .map(|result| result.rows_affected() == 1)
    .map_err(store_err)
}

impl ArtistStore for Sqlite {
    async fn insert_artist(&self, artist: &Artist) -> Result<bool, CoreError> {
        let summary = &artist.summary;
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        if !insert_artist_row(&mut tx, summary).await? {
            return Ok(false);
        }
        cover_artist(&mut tx, &summary.id, &artist.albums).await?;
        tx.commit().await.map_err(store_err)?;
        Ok(true)
    }

    async fn cover_albums(&self, id: &MusicBrainzId, albums: &[Album]) -> Result<bool, CoreError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        let stored: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM artists WHERE mbid = ?1)")
                .bind(id.as_str())
                .fetch_one(&mut *tx)
                .await
                .map_err(store_err)?;
        if !stored {
            return Ok(false);
        }
        cover_artist(&mut tx, id, albums).await?;
        tx.commit().await.map_err(store_err)?;
        Ok(true)
    }

    async fn artists(&self) -> Result<Vec<ArtistSummary>, CoreError> {
        let rows: Vec<ArtistRow> = sqlx::query_as(
            "SELECT mbid, name, kind, country, disambiguation FROM artists \
             ORDER BY name, mbid",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(id, name, kind, country, disambiguation)| {
                Ok(ArtistSummary {
                    id: music_id(&id)?,
                    name,
                    kind,
                    country: country
                        .map(|code| CountryCode::parse(&code).ok_or(CoreError::Store))
                        .transpose()?,
                    disambiguation,
                })
            })
            .collect()
    }

    async fn albums(
        &self,
        id: &MusicBrainzId,
    ) -> Result<Option<Vec<(Album, AlbumState)>>, CoreError> {
        // One snapshot for the existence check and the rows.
        let mut tx = self.pool.begin().await.map_err(store_err)?;
        let stored: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM artists WHERE mbid = ?1)")
                .bind(id.as_str())
                .fetch_one(&mut *tx)
                .await
                .map_err(store_err)?;
        if !stored {
            return Ok(None);
        }
        let rows: Vec<AlbumRow> = sqlx::query_as(
            "SELECT al.mbid, al.title, al.year, al.in_library, al.needs_check, al.import_error \
             FROM artist_albums aa \
             JOIN albums al ON al.mbid = aa.album_id WHERE aa.artist_id = ?1 \
             ORDER BY al.year IS NULL, al.year, al.title, al.mbid",
        )
        .bind(id.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(id, title, year, in_library, needs_check, import_error)| {
                Ok((
                    Album {
                        id: music_id(&id)?,
                        title,
                        year: year.map(narrow).transpose()?,
                    },
                    if in_library {
                        AlbumState::InLibrary { needs_check }
                    } else {
                        AlbumState::Wanted { import_error }
                    },
                ))
            })
            .collect::<Result<_, CoreError>>()
            .map(Some)
    }
}

impl AlbumStore for Sqlite {
    async fn wanted_albums(&self) -> Result<Vec<(Album, String)>, CoreError> {
        let rows: Vec<(String, String, Option<i64>, String)> = sqlx::query_as(
            "SELECT al.mbid, al.title, al.year, ar.name FROM albums al \
             JOIN artists ar ON ar.mbid = (SELECT a.mbid FROM artist_albums aa \
                 JOIN artists a ON a.mbid = aa.artist_id \
                 WHERE aa.album_id = al.mbid ORDER BY a.name, a.mbid LIMIT 1) \
             WHERE al.in_library = 0 \
             ORDER BY ar.name, ar.mbid, al.year IS NULL, al.year, al.title, al.mbid",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(id, title, year, artist)| {
                Ok((
                    Album {
                        id: music_id(&id)?,
                        title,
                        year: year.map(narrow).transpose()?,
                    },
                    artist,
                ))
            })
            .collect()
    }

    async fn album_searches(&self) -> Result<Vec<(MusicBrainzId, LastSearch)>, CoreError> {
        let rows: Vec<AlbumSearchRow> = sqlx::query_as(
            "SELECT mbid, searched_at, search_failed, torrent_hash, import_error FROM albums \
             WHERE searched_at IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(id, at, failed, hash, import_error)| {
                let outcome = match (hash, failed) {
                    (Some(hash), 0) => {
                        SearchOutcome::Sent(InfoHash::parse(&hash).ok_or(CoreError::Store)?)
                    }
                    (None, 0) => SearchOutcome::NotFound,
                    (None, 1) => SearchOutcome::Failed,
                    _ => return Err(CoreError::Store),
                };
                Ok((
                    music_id(&id)?,
                    LastSearch {
                        at,
                        outcome,
                        import_error,
                    },
                ))
            })
            .collect()
    }

    async fn record_album_search(
        &self,
        id: &MusicBrainzId,
        search: &LastSearch,
    ) -> Result<(), CoreError> {
        let failed = match search.outcome {
            SearchOutcome::NotFound => 0,
            SearchOutcome::Failed => 1,
            SearchOutcome::Sent(_) => return Err(CoreError::Store),
        };
        sqlx::query(
            "UPDATE albums SET searched_at = ?1, search_failed = ?2 \
             WHERE mbid = ?3 AND torrent_hash IS NULL",
        )
        .bind(search.at)
        .bind(failed)
        .bind(id.as_str())
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_err)
    }

    async fn claim_album_download(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        at: i64,
    ) -> Result<bool, CoreError> {
        sqlx::query(
            "UPDATE albums SET torrent_hash = ?1, searched_at = ?2, search_failed = 0, \
             import_error = NULL, missing_since = NULL \
             WHERE mbid = ?3 AND torrent_hash IS NULL AND in_library = 0",
        )
        .bind(hash.as_str())
        .bind(at)
        .bind(id.as_str())
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(store_err)
    }

    async fn release_album_download(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        at: i64,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE albums SET torrent_hash = NULL, search_failed = 1, searched_at = ?1, \
             import_error = NULL, missing_since = NULL \
             WHERE mbid = ?2 AND torrent_hash = ?3 AND in_library = 0",
        )
        .bind(at)
        .bind(id.as_str())
        .bind(hash.as_str())
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_err)
    }

    async fn mark_album_imported(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        needs_check: bool,
    ) -> Result<bool, CoreError> {
        sqlx::query(
            "UPDATE albums SET in_library = 1, needs_check = ?1, import_error = NULL \
             WHERE mbid = ?2 AND torrent_hash = ?3 AND in_library = 0",
        )
        .bind(needs_check)
        .bind(id.as_str())
        .bind(hash.as_str())
        .execute(&self.pool)
        .await
        .map(|result| result.rows_affected() == 1)
        .map_err(store_err)
    }

    async fn record_album_import_failure(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        error: &str,
    ) -> Result<(), CoreError> {
        sqlx::query(
            "UPDATE albums SET import_error = ?1 \
             WHERE mbid = ?2 AND torrent_hash = ?3 AND in_library = 0",
        )
        .bind(error)
        .bind(id.as_str())
        .bind(hash.as_str())
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_err)
    }
}

impl LidarrMigrationStore for Sqlite {
    async fn migrate_artist(
        &self,
        artist: &Artist,
        folders: &[(MusicBrainzId, String)],
    ) -> Result<(), CoreError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        insert_artist_row(&mut tx, &artist.summary).await?;
        cover_artist(&mut tx, &artist.summary.id, &artist.albums).await?;
        for (album, folder) in folders {
            // A folder set by an earlier run, or an Import's NULL, is kept.
            sqlx::query(
                "UPDATE albums SET in_library = 1, library_path = ?1 \
                 WHERE mbid = ?2 AND in_library = 0 \
                 AND mbid IN (SELECT album_id FROM artist_albums WHERE artist_id = ?3)",
            )
            .bind(folder)
            .bind(album.as_str())
            .bind(artist.summary.id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        }
        tx.commit().await.map_err(store_err)
    }
}

async fn cover_artist(
    tx: &mut sqlx::SqliteConnection,
    artist: &MusicBrainzId,
    albums: &[Album],
) -> Result<(), CoreError> {
    for album in albums {
        // Title and year follow the source; the Library state is kept.
        sqlx::query(
            "INSERT INTO albums (mbid, title, year) VALUES (?1, ?2, ?3) \
             ON CONFLICT(mbid) DO UPDATE SET title = excluded.title, year = excluded.year",
        )
        .bind(album.id.as_str())
        .bind(&album.title)
        .bind(album.year.map(i64::from))
        .execute(&mut *tx)
        .await
        .map_err(store_err)?;
        sqlx::query(
            "INSERT INTO artist_albums (artist_id, album_id) VALUES (?1, ?2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(artist.as_str())
        .bind(album.id.as_str())
        .execute(&mut *tx)
        .await
        .map_err(store_err)?;
    }
    Ok(())
}

fn music_id(text: &str) -> Result<MusicBrainzId, CoreError> {
    MusicBrainzId::parse(text).ok_or(CoreError::Store)
}

fn tmdb_id(value: i64) -> Result<TmdbId, CoreError> {
    TmdbId::new(narrow(value)?).ok_or(CoreError::Store)
}

impl WatchedStore for Sqlite {
    async fn watched(
        &self,
        user: UserId,
        show: TmdbId,
    ) -> Result<Vec<(SeasonNumber, EpisodeNumber)>, CoreError> {
        let rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT season, number FROM watched WHERE user_id = ?1 AND show_id = ?2",
        )
        .bind(user.get())
        .bind(i64::from(show.get()))
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        rows.into_iter()
            .map(|(season, number)| {
                Ok((
                    SeasonNumber::new(narrow(season)?),
                    EpisodeNumber::new(narrow(number)?),
                ))
            })
            .collect()
    }

    async fn mark_watched(
        &self,
        user: UserId,
        show: TmdbId,
        episodes: &[(SeasonNumber, EpisodeNumber)],
    ) -> Result<(), CoreError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        for (season, number) in episodes {
            sqlx::query(
                "INSERT INTO watched (user_id, show_id, season, number) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT DO NOTHING",
            )
            .bind(user.get())
            .bind(i64::from(show.get()))
            .bind(i64::from(season.get()))
            .bind(i64::from(number.get()))
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        }
        tx.commit().await.map_err(store_err)
    }

    async fn unmark_watched(
        &self,
        user: UserId,
        show: TmdbId,
        episodes: &[(SeasonNumber, EpisodeNumber)],
    ) -> Result<(), CoreError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        for (season, number) in episodes {
            sqlx::query(
                "DELETE FROM watched \
                 WHERE user_id = ?1 AND show_id = ?2 AND season = ?3 AND number = ?4",
            )
            .bind(user.get())
            .bind(i64::from(show.get()))
            .bind(i64::from(season.get()))
            .bind(i64::from(number.get()))
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        }
        tx.commit().await.map_err(store_err)
    }

    async fn watched_movies(&self, user: UserId) -> Result<Vec<TmdbId>, CoreError> {
        let rows: Vec<(i64,)> =
            sqlx::query_as("SELECT movie_id FROM movie_watched WHERE user_id = ?1")
                .bind(user.get())
                .fetch_all(&self.pool)
                .await
                .map_err(store_err)?;
        rows.into_iter().map(|(id,)| tmdb_id(id)).collect()
    }

    async fn mark_movie_watched(&self, user: UserId, movie: TmdbId) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO movie_watched (user_id, movie_id) VALUES (?1, ?2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(user.get())
        .bind(i64::from(movie.get()))
        .execute(&self.pool)
        .await
        .map_err(store_err)
        .map(|_| ())
    }

    async fn unmark_movie_watched(&self, user: UserId, movie: TmdbId) -> Result<(), CoreError> {
        sqlx::query("DELETE FROM movie_watched WHERE user_id = ?1 AND movie_id = ?2")
            .bind(user.get())
            .bind(i64::from(movie.get()))
            .execute(&self.pool)
            .await
            .map_err(store_err)
            .map(|_| ())
    }
}

impl ScheduleStore for Sqlite {
    async fn last_run(&self, job: Job) -> Result<Option<i64>, CoreError> {
        let row: Option<(i64,)> = sqlx::query_as("SELECT last_run FROM schedule WHERE job = ?1")
            .bind(job.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(store_err)?;
        Ok(row.map(|(at,)| at))
    }

    async fn set_last_run(&self, job: Job, at: i64) -> Result<(), CoreError> {
        sqlx::query(
            "INSERT INTO schedule (job, last_run) VALUES (?1, ?2) \
             ON CONFLICT(job) DO UPDATE SET last_run = excluded.last_run",
        )
        .bind(job.as_str())
        .bind(at)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_err)
    }
}

/// `shows` columns: id, title, first air date, poster, origin country.
type ShowRow = (i64, String, Option<String>, Option<String>, Option<String>);

/// `movies` columns: id, title, release date, poster, digital release, physical release.
type MovieRow = (
    i64,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// `movies` search columns: id, searched at, search failed, hash, import error.
type MovieSearchRow = (i64, i64, i64, Option<String>, Option<String>);
/// `albums` listing columns: mbid, title, year, in library, needs check, import error.
type AlbumRow = (String, String, Option<i64>, bool, bool, Option<String>);
/// `albums` search columns: id, searched at, search failed, hash, import error.
type AlbumSearchRow = (String, i64, i64, Option<String>, Option<String>);

/// `episodes` columns: season, number, searched at, search failed, hash, import error.
type SearchRow = (i64, i64, i64, i64, Option<String>, Option<String>);

fn store_err(_: sqlx::Error) -> CoreError {
    CoreError::Store
}

fn narrow<T: TryFrom<i64>>(value: i64) -> Result<T, CoreError> {
    T::try_from(value).map_err(|_| CoreError::Store)
}

fn air_date(text: Option<String>) -> Result<Option<AirDate>, CoreError> {
    text.map(|text| AirDate::parse(&text).ok_or(CoreError::Store))
        .transpose()
}

fn user_from(id: i64, username: String) -> Result<User, CoreError> {
    Ok(User {
        id: UserId::new(id),
        username: Username::new(username).map_err(|_| CoreError::Store)?,
    })
}

impl SentDownloadStore for Sqlite {
    async fn sent_downloads(&self) -> Result<Vec<InfoHash>, CoreError> {
        let hashes: Vec<String> = sqlx::query_scalar(
            "SELECT torrent_hash FROM episodes WHERE torrent_hash IS NOT NULL AND in_library = 0 \
             UNION SELECT torrent_hash FROM movies WHERE torrent_hash IS NOT NULL AND in_library = 0 \
             UNION SELECT torrent_hash FROM albums WHERE torrent_hash IS NOT NULL AND in_library = 0",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_err)?;
        hashes
            .iter()
            .map(|hash| InfoHash::parse(hash).ok_or(CoreError::Store))
            .collect()
    }

    async fn record_missing(
        &self,
        missing: &[InfoHash],
        at: i64,
        lost_before: i64,
    ) -> Result<(), CoreError> {
        // `instr` finds whole hashes only: they are 40 hex digits and hold no comma.
        let missing = missing
            .iter()
            .map(InfoHash::as_str)
            .collect::<Vec<_>>()
            .join(",");
        let mut tx = self
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(store_err)?;
        for table in ["episodes", "movies", "albums"] {
            sqlx::query(AssertSqlSafe(format!(
                "UPDATE {table} SET missing_since = NULL \
                 WHERE missing_since IS NOT NULL AND instr(?1, torrent_hash) = 0"
            )))
            .bind(&missing)
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
            sqlx::query(AssertSqlSafe(format!(
                "UPDATE {table} SET missing_since = ?2 \
                 WHERE missing_since IS NULL AND in_library = 0 AND instr(?1, torrent_hash) > 0"
            )))
            .bind(&missing)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
            sqlx::query(AssertSqlSafe(format!(
                "UPDATE {table} SET torrent_hash = NULL, search_failed = 1, searched_at = ?1, \
                 import_error = NULL, missing_since = NULL \
                 WHERE in_library = 0 AND missing_since <= ?2"
            )))
            .bind(at)
            .bind(lost_before)
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        }
        sqlx::query(SWEEP)
            .execute(&mut *tx)
            .await
            .map_err(store_err)?;
        tx.commit().await.map_err(store_err)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use entertainarr_core::{PathMapping, library_file};
    use sqlx::{Connection, SqliteConnection};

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

    async fn session_count(path: &Path) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
            .fetch_one(&mut raw(path).await)
            .await
            .expect("count")
    }

    #[tokio::test]
    async fn fresh_database_applies_the_migrations_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        drop(Sqlite::open(&path).await.expect("first open"));
        drop(Sqlite::open(&path).await.expect("second open"));
        let (applied, succeeded): (i64, i64) =
            sqlx::query_as("SELECT COUNT(*), COALESCE(SUM(success), 0) FROM _sqlx_migrations")
                .fetch_one(&mut raw(&path).await)
                .await
                .expect("migrations table");
        assert_eq!(applied, 21);
        assert_eq!(succeeded, 21);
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
        assert_eq!(session_count(&path).await, 2);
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

    fn token_name(name: &str) -> TokenName {
        TokenName::new(name).expect("token name")
    }

    #[tokio::test]
    async fn access_token_resolves_to_its_owner_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        let name = token_name("assistant");
        for (user, hash) in [(bob, [2; 32]), (alice, [1; 32]), (alice, [4; 32])] {
            store
                .insert_access_token(user, &name, &hash, 10)
                .await
                .expect("insert");
        }
        let owner = |id, name| {
            Some(User {
                id,
                username: username(name),
            })
        };
        let found = store.find_access_token(&[1; 32]).await.expect("lookup");
        assert_eq!(found, owner(alice, "alice"));
        let found = store.find_access_token(&[2; 32]).await.expect("lookup");
        assert_eq!(found, owner(bob, "bob"));
        assert_eq!(
            store.find_access_token(&[3; 32]).await.expect("lookup"),
            None
        );
    }

    #[tokio::test]
    async fn tokens_are_listed_for_their_owner_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        let name = token_name("assistant");
        let mut ids = Vec::new();
        for (user, hash) in [(alice, [1; 32]), (bob, [2; 32]), (alice, [3; 32])] {
            let id = store
                .insert_access_token(user, &name, &hash, 10)
                .await
                .expect("insert");
            ids.push(id);
        }
        let listed =
            |tokens: Vec<AccessToken>| tokens.into_iter().map(|t| t.id).collect::<Vec<_>>();
        let tokens = store.access_tokens(alice).await.expect("alice");
        assert_eq!(listed(tokens), [ids[0], ids[2]]);
        let tokens = store.access_tokens(bob).await.expect("bob");
        assert_eq!(listed(tokens), [ids[1]]);
    }

    #[tokio::test]
    async fn revoking_needs_the_owner() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        let id = store
            .insert_access_token(alice, &token_name("assistant"), &[1; 32], 10)
            .await
            .expect("insert");
        assert!(!store.delete_access_token(bob, id).await.expect("bob"));
        assert!(
            store
                .find_access_token(&[1; 32])
                .await
                .expect("lookup")
                .is_some()
        );
        assert!(store.delete_access_token(alice, id).await.expect("alice"));
        assert_eq!(
            store.find_access_token(&[1; 32]).await.expect("lookup"),
            None
        );
    }

    #[tokio::test]
    async fn same_name_tokens_are_stored_and_revoked_separately() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let name = token_name("assistant");
        let first = store
            .insert_access_token(alice, &name, &[1; 32], 20)
            .await
            .expect("first");
        let second = store
            .insert_access_token(alice, &name, &[2; 32], 10)
            .await
            .expect("second");
        let listed =
            |tokens: Vec<AccessToken>| tokens.into_iter().map(|t| t.id).collect::<Vec<_>>();
        let tokens = store.access_tokens(alice).await.expect("list");
        assert_eq!(listed(tokens), [second, first]);
        assert!(
            store
                .delete_access_token(alice, first)
                .await
                .expect("delete")
        );
        let tokens = store.access_tokens(alice).await.expect("list");
        assert_eq!(listed(tokens), [second]);
    }

    #[tokio::test]
    async fn removing_a_user_deletes_only_their_access_tokens() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        for (user, hash) in [(alice, [1; 32]), (alice, [2; 32]), (bob, [3; 32])] {
            store
                .insert_access_token(user, &token_name("assistant"), &hash, 10)
                .await
                .expect("insert");
        }
        let total = "SELECT COUNT(*) FROM access_tokens";
        assert_eq!(count(&path, total).await, 3);
        assert!(store.delete_user(alice).await.expect("delete"));
        assert_eq!(count(&path, total).await, 1);
        assert!(
            store
                .find_access_token(&[3; 32])
                .await
                .expect("lookup")
                .is_some()
        );
    }

    #[tokio::test]
    async fn access_token_of_vanished_user_is_not_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        store
            .insert_access_token(alice, &token_name("assistant"), &[1; 32], 10)
            .await
            .expect("insert");
        raw_exec(&dir.path().join("db.sqlite"), "DELETE FROM users").await;
        assert_eq!(
            store.find_access_token(&[1; 32]).await.expect("lookup"),
            None
        );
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

    fn tmdb(id: u32) -> TmdbId {
        TmdbId::new(id).expect("id")
    }

    fn episode(season: u16, number: u16, title: &str, air_date: Option<&str>) -> Episode {
        Episode {
            season: SeasonNumber::new(season),
            number: EpisodeNumber::new(number),
            title: title.into(),
            air_date: air_date.map(|d| AirDate::parse(d).expect("date")),
        }
    }

    fn show(id: u32, title: &str, episodes: Vec<Episode>) -> Show {
        Show {
            summary: ShowSummary {
                id: tmdb(id),
                title: title.into(),
                first_air_date: None,
                poster_url: None,
                origin_country: None,
            },
            episodes,
        }
    }

    async fn episodes_of(store: &Sqlite, id: u32) -> Option<Vec<(Episode, bool)>> {
        store.show_episodes(tmdb(id)).await.expect("episodes")
    }

    async fn raw_exec(path: &Path, sql: &str) {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(&mut raw(path).await)
            .await
            .expect("raw sql");
    }

    async fn count(path: &Path, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&mut raw(path).await)
            .await
            .expect("count")
    }

    #[tokio::test]
    async fn episodes_listed_by_season_then_number() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let keys = [(2, 1), (1, 2), (1, 1), (1, 10)];
        let episodes = keys.map(|(s, n)| episode(s, n, "t", None)).to_vec();
        assert!(
            store
                .insert_show(&show(1, "Show", episodes))
                .await
                .expect("insert")
        );
        let listed: Vec<_> = episodes_of(&store, 1)
            .await
            .expect("stored")
            .into_iter()
            .map(|(e, _)| (e.season.get(), e.number.get()))
            .collect();
        assert_eq!(listed, [(1, 1), (1, 2), (1, 10), (2, 1)]);
    }

    #[tokio::test]
    async fn show_without_episodes_lists_none_and_unknown_show_is_absent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        store
            .insert_show(&show(1, "Empty", vec![]))
            .await
            .expect("insert");
        assert_eq!(episodes_of(&store, 1).await, Some(vec![]));
        assert_eq!(episodes_of(&store, 2).await, None);
    }

    #[tokio::test]
    async fn subscribing_twice_creates_no_duplicate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let first = show(1, "First", vec![episode(1, 1, "a", None)]);
        let second = show(
            1,
            "Second",
            vec![episode(1, 1, "b", None), episode(1, 2, "c", None)],
        );
        assert!(store.insert_show(&first).await.expect("first"));
        assert!(!store.insert_show(&second).await.expect("second"));
        assert_eq!(
            store.list_shows().await.expect("list"),
            std::slice::from_ref(&first.summary)
        );
        assert_eq!(
            episodes_of(&store, 1).await,
            Some(vec![(first.episodes[0].clone(), false)])
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_subscribes_store_the_show_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(8));
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let store = store.clone();
                let barrier = Arc::clone(&barrier);
                tokio::spawn(async move {
                    let show = show(
                        1,
                        "Show",
                        vec![episode(1, 1, "a", None), episode(1, 2, "b", None)],
                    );
                    barrier.wait().await;
                    store.insert_show(&show).await
                })
            })
            .collect();
        let mut created = 0;
        for task in tasks {
            if task.await.expect("join").expect("insert") {
                created += 1;
            }
        }
        assert_eq!(created, 1);
        assert_eq!(store.list_shows().await.expect("list").len(), 1);
        assert_eq!(episodes_of(&store, 1).await.expect("stored").len(), 2);
    }

    #[tokio::test]
    async fn duplicate_episode_keeps_the_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let episodes = vec![episode(1, 1, "first", None), episode(1, 1, "second", None)];
        assert!(
            store
                .insert_show(&show(1, "Show", episodes))
                .await
                .expect("insert")
        );
        let stored = episodes_of(&store, 1).await.expect("stored");
        assert_eq!(stored, [(episode(1, 1, "first", None), false)]);
    }

    #[tokio::test]
    async fn failed_episode_insert_stores_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        raw_exec(
            &path,
            "CREATE TRIGGER refuse BEFORE INSERT ON episodes BEGIN SELECT RAISE(ABORT, 'no'); END",
        )
        .await;
        let result = store
            .insert_show(&show(1, "Show", vec![episode(1, 1, "a", None)]))
            .await;
        assert!(matches!(result, Err(CoreError::Store)));
        assert_eq!(count(&path, "SELECT COUNT(*) FROM shows").await, 0);
        assert_eq!(count(&path, "SELECT COUNT(*) FROM episodes").await, 0);
    }

    type StateRow = (i64, Option<i64>, i64, Option<String>, Option<String>);

    async fn states(path: &Path) -> Vec<StateRow> {
        sqlx::query_as(
            "SELECT in_library, searched_at, search_failed, torrent_hash, import_error \
             FROM episodes ORDER BY season, number",
        )
        .fetch_all(&mut raw(path).await)
        .await
        .expect("states")
    }

    #[tokio::test]
    async fn episode_update_keeps_every_episode_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let old: Vec<_> = (1..=5)
            .map(|n| episode(1, n, "old", Some("2020-01-01")))
            .collect();
        store
            .insert_show(&show(1, "Show", old))
            .await
            .expect("insert");
        claim(&store, 1, 1, 1, 'a').await;
        store
            .mark_imported(tmdb(1), s1(), e1(), &infohash('a'))
            .await
            .expect("import");
        claim(&store, 1, 1, 2, 'b').await;
        claim(&store, 1, 1, 3, 'c').await;
        store
            .record_import_failure(tmdb(1), s1(), EpisodeNumber::new(3), &infohash('c'), "boom")
            .await
            .expect("record");
        for (number, at_, outcome) in [
            (4, 40, SearchOutcome::NotFound),
            (5, 50, SearchOutcome::Failed),
        ] {
            store
                .record_search(tmdb(1), s1(), EpisodeNumber::new(number), &at(at_, outcome))
                .await
                .expect("record");
        }
        let before = states(&path).await;

        let new: Vec<_> = (1..=5)
            .map(|n| episode(1, n, "new", Some("2021-02-02")))
            .collect();
        assert!(store.update_episodes(tmdb(1), &new).await.expect("update"));

        assert_eq!(states(&path).await, before);
        let stored = episodes_of(&store, 1).await.expect("stored");
        let expected: Vec<_> = new
            .into_iter()
            .zip([true, false, false, false, false])
            .collect();
        assert_eq!(stored, expected);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn episode_update_waits_for_another_writer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = Arc::new(store_with_episodes(&dir).await);
        let mut writer = raw(&path).await;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut writer)
            .await
            .expect("begin");
        sqlx::query("UPDATE shows SET title = 'locked' WHERE tmdb_id = 1")
            .execute(&mut writer)
            .await
            .expect("write");

        let update = tokio::spawn({
            let store = Arc::clone(&store);
            async move {
                store
                    .update_episodes(tmdb(1), &[episode(1, 3, "c", None)])
                    .await
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        sqlx::query("COMMIT")
            .execute(&mut writer)
            .await
            .expect("commit");

        let updated = tokio::time::timeout(std::time::Duration::from_secs(5), update)
            .await
            .expect("update finishes")
            .expect("join");
        assert!(matches!(updated, Ok(true)));
        let stored = episodes_of(&store, 1).await.expect("stored");
        assert_eq!(stored.len(), 3);
    }

    #[tokio::test]
    async fn episode_update_adds_new_episodes_in_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        let added = episode(3, 1, "new", Some("2022-03-03"));
        let updated = store
            .update_episodes(tmdb(1), std::slice::from_ref(&added))
            .await
            .expect("update");
        assert!(updated);
        let stored = episodes_of(&store, 1).await.expect("stored");
        assert_eq!(stored.len(), 3);
        assert_eq!(stored.last(), Some(&(added, false)));
        let path = dir.path().join("db.sqlite");
        assert_eq!(states(&path).await.last(), Some(&(0, None, 0, None, None)));
        assert_eq!(searches_of(&store).await, []);
    }

    #[tokio::test]
    async fn episode_update_of_an_unknown_show_stores_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let updated = store
            .update_episodes(tmdb(1), &[episode(1, 1, "a", None)])
            .await;
        assert!(matches!(updated, Ok(false)));
        assert_eq!(count(&path, "SELECT COUNT(*) FROM episodes").await, 0);
        assert_eq!(count(&path, "SELECT COUNT(*) FROM shows").await, 0);
    }

    #[tokio::test]
    async fn failed_episode_update_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        raw_exec(
            &dir.path().join("db.sqlite"),
            "CREATE TRIGGER refuse BEFORE INSERT ON episodes WHEN NEW.number = 9 \
             BEGIN SELECT RAISE(ABORT, 'x'); END",
        )
        .await;
        let result = store
            .update_episodes(
                tmdb(1),
                &[episode(1, 1, "retitled", None), episode(1, 9, "new", None)],
            )
            .await;
        assert!(matches!(result, Err(CoreError::Store)));
        let stored = episodes_of(&store, 1).await.expect("stored");
        assert_eq!(
            stored,
            [
                (episode(1, 1, "a", None), false),
                (episode(1, 2, "b", None), false)
            ]
        );
    }

    type MigrationFile = (SeasonNumber, EpisodeNumber, String);
    type LibraryRow = (i64, i64, i64, Option<String>);

    fn file(season: u16, number: u16, path: &str) -> MigrationFile {
        (
            SeasonNumber::new(season),
            EpisodeNumber::new(number),
            path.into(),
        )
    }

    fn row(season: i64, number: i64, in_library: i64, path: Option<&str>) -> LibraryRow {
        (season, number, in_library, path.map(Into::into))
    }

    async fn migrate(store: &Sqlite, show: &Show, files: &[MigrationFile]) {
        store.migrate_show(show, files).await.expect("migrate");
    }

    async fn library_rows(path: &Path, show: i64) -> Vec<LibraryRow> {
        sqlx::query_as(
            "SELECT season, number, in_library, library_path FROM episodes \
             WHERE show_id = ?1 ORDER BY season, number",
        )
        .bind(show)
        .fetch_all(&mut raw(path).await)
        .await
        .expect("rows")
    }

    #[tokio::test]
    async fn migration_subscribes_and_puts_on_disk_episodes_in_the_library() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        let other = show(
            2,
            "Other",
            vec![episode(1, 1, "o1", None), episode(1, 2, "o2", None)],
        );
        store.insert_show(&other).await.expect("decoy");
        let episodes = vec![
            episode(1, 1, "a", None),
            episode(1, 2, "b", None),
            episode(1, 3, "c", None),
            episode(2, 1, "d", None),
        ];
        let p = "/data/tv/Show/S01E01-E02.mkv";
        migrate(
            &store,
            &show(1, "Show", episodes),
            &[file(1, 1, p), file(1, 2, p)],
        )
        .await;

        let titles: Vec<_> = store.list_shows().await.expect("list");
        let titles: Vec<_> = titles.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["Other", "Show"]);
        let flags: Vec<_> = episodes_of(&store, 1)
            .await
            .expect("stored")
            .into_iter()
            .map(|(_, l)| l)
            .collect();
        assert_eq!(flags, [true, true, false, false]);
        assert_eq!(
            library_rows(&path, 1).await,
            [
                row(1, 1, 1, Some(p)),
                row(1, 2, 1, Some(p)),
                row(1, 3, 0, None),
                row(2, 1, 0, None)
            ]
        );
        assert_eq!(
            library_rows(&path, 2).await,
            [row(1, 1, 0, None), row(1, 2, 0, None)]
        );
    }

    #[tokio::test]
    async fn migrating_twice_duplicates_nothing_and_keeps_the_first_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        let one = show(
            1,
            "Show",
            vec![episode(1, 1, "a", None), episode(1, 2, "b", None)],
        );
        migrate(&store, &one, &[file(1, 1, "/data/tv/a.mkv")]).await;
        let files = [file(1, 1, "/data/tv/b.mkv"), file(1, 2, "/data/tv/c.mkv")];
        migrate(&store, &one, &files).await;

        assert_eq!(count(&path, "SELECT COUNT(*) FROM shows").await, 1);
        assert_eq!(count(&path, "SELECT COUNT(*) FROM episodes").await, 2);
        assert_eq!(
            library_rows(&path, 1).await,
            [
                row(1, 1, 1, Some("/data/tv/a.mkv")),
                row(1, 2, 1, Some("/data/tv/c.mkv"))
            ]
        );
    }

    #[tokio::test]
    async fn migration_keeps_an_existing_subscriptions_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        let old = vec![
            episode(1, 1, "a", None),
            episode(1, 2, "b", None),
            episode(1, 3, "c", None),
        ];
        store
            .insert_show(&show(1, "Old", old))
            .await
            .expect("insert");
        claim(&store, 1, 1, 1, 'a').await;
        let imported = store
            .mark_imported(tmdb(1), s1(), e1(), &infohash('a'))
            .await
            .expect("import");
        assert!(imported);
        claim(&store, 1, 1, 2, 'b').await;
        let before = store.searches(tmdb(1)).await.expect("searches");

        let new = vec![
            episode(1, 1, "a2", None),
            episode(1, 2, "b2", None),
            episode(1, 3, "c2", None),
            episode(1, 4, "d", None),
        ];
        migrate(
            &store,
            &show(1, "New", new),
            &[file(1, 1, "/x"), file(1, 2, "/y")],
        )
        .await;

        let shows = store.list_shows().await.expect("list");
        assert_eq!(shows.len(), 1);
        assert_eq!(shows[0].title, "Old");
        assert_eq!(store.searches(tmdb(1)).await.expect("searches"), before);
        let stored: Vec<_> = episodes_of(&store, 1)
            .await
            .expect("stored")
            .into_iter()
            .map(|(e, l)| (e.title, l))
            .collect();
        let titles = [("a2", true), ("b2", true), ("c2", false), ("d", false)];
        assert_eq!(stored, titles.map(|(t, l)| (t.to_owned(), l)));
        assert_eq!(
            library_rows(&path, 1).await,
            [
                row(1, 1, 1, None),
                row(1, 2, 1, Some("/y")),
                row(1, 3, 0, None),
                row(1, 4, 0, None)
            ]
        );
    }

    #[tokio::test]
    async fn migration_ignores_a_file_for_an_unknown_episode() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        let files = [file(1, 1, "/a"), file(1, 9, "/z"), file(2, 1, "/w")];
        migrate(
            &store,
            &show(1, "Show", vec![episode(1, 1, "a", None)]),
            &files,
        )
        .await;

        assert_eq!(count(&path, "SELECT COUNT(*) FROM episodes").await, 1);
        assert_eq!(library_rows(&path, 1).await, [row(1, 1, 1, Some("/a"))]);
    }

    #[tokio::test]
    async fn library_path_schema_change_keeps_existing_episodes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0016").await;
        let hash = "a".repeat(40);
        raw_exec(
            &path,
            &format!(
                "INSERT INTO shows (tmdb_id, title) VALUES (1, 'Old'); \
                 INSERT INTO episodes (show_id, season, number, title, in_library) \
                 VALUES (1, 1, 1, 'a', 1); \
                 INSERT INTO episodes (show_id, season, number, title, searched_at, torrent_hash) \
                 VALUES (1, 1, 2, 'b', 5, '{hash}'); \
                 INSERT INTO episodes (show_id, season, number, title) VALUES (1, 1, 3, 'c')"
            ),
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");
        assert_eq!(
            library_rows(&path, 1).await,
            [row(1, 1, 1, None), row(1, 2, 0, None), row(1, 3, 0, None)]
        );
        let stored = episodes_of(&store, 1).await.expect("stored");
        let flags: Vec<_> = stored.iter().map(|(e, l)| (e.title.as_str(), *l)).collect();
        assert_eq!(flags, [("a", true), ("b", false), ("c", false)]);
        assert_eq!(
            store.searches(tmdb(1)).await.expect("searches"),
            [(s1(), e2(), at(5, SearchOutcome::Sent(infohash('a'))))]
        );

        let all = vec![
            episode(1, 1, "a", None),
            episode(1, 2, "b", None),
            episode(1, 3, "c", None),
        ];
        migrate(
            &store,
            &show(1, "Old", all),
            &[file(1, 1, "/x"), file(1, 3, "/z")],
        )
        .await;
        assert_eq!(
            library_rows(&path, 1).await,
            [
                row(1, 1, 1, None),
                row(1, 2, 0, None),
                row(1, 3, 1, Some("/z"))
            ]
        );
    }

    #[tokio::test]
    async fn failed_migration_changes_nothing() {
        let rows = [
            (
                "insert refused",
                "CREATE TRIGGER refuse BEFORE INSERT ON shows BEGIN SELECT RAISE(ABORT, 'no'); END",
                show(2, "Two", vec![]),
                vec![],
            ),
            (
                "episode refused",
                "CREATE TRIGGER refuse BEFORE INSERT ON episodes WHEN NEW.number = 2 \
                 BEGIN SELECT RAISE(ABORT, 'no'); END",
                show(
                    2,
                    "Two",
                    vec![episode(1, 1, "a", None), episode(1, 2, "b", None)],
                ),
                vec![],
            ),
            (
                "library update refused",
                "CREATE TRIGGER refuse BEFORE UPDATE OF library_path ON episodes \
                 BEGIN SELECT RAISE(ABORT, 'no'); END",
                show(2, "Two", vec![episode(1, 1, "a", None)]),
                vec![file(1, 1, "/a")],
            ),
        ];
        for (name, trigger, show, files) in rows {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("db.sqlite");
            let store = open_in(&dir).await;
            raw_exec(&path, trigger).await;
            let result = store.migrate_show(&show, &files).await;
            assert!(matches!(result, Err(CoreError::Store)), "{name}");
            assert_eq!(
                count(&path, "SELECT COUNT(*) FROM shows").await,
                0,
                "{name}"
            );
            assert_eq!(
                count(&path, "SELECT COUNT(*) FROM episodes").await,
                0,
                "{name}"
            );
        }
    }

    /// Saves and returns the count added with the stored choice.
    async fn save(
        store: &Sqlite,
        show: &Show,
        files: &[MigrationFile],
        wanted: Option<WantedEpisodes>,
    ) -> Option<(usize, WantedEpisodes)> {
        let saved = store.save_scanned_show(show, files, wanted).await;
        saved.expect("save").map(|s| (s.added, s.wanted))
    }

    fn from_date(date: &str) -> WantedEpisodes {
        WantedEpisodes::AiringFrom(AirDate::parse(date).expect("date"))
    }

    fn numbered_show(title: &str, numbers: &[u16]) -> Show {
        let episodes = numbers.iter().map(|&n| episode(1, n, title, None));
        show(1, title, episodes.collect())
    }

    async fn fresh() -> (tempfile::TempDir, std::path::PathBuf, Sqlite) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        (dir, path, store)
    }

    async fn totals(path: &Path) -> (i64, i64) {
        let shows = count(path, "SELECT COUNT(*) FROM shows").await;
        (shows, count(path, "SELECT COUNT(*) FROM episodes").await)
    }

    #[tokio::test]
    async fn scanned_show_is_saved_with_its_choice_and_paths() {
        for wanted in [from_date("2024-05-01"), WantedEpisodes::Everything] {
            let (_dir, path, store) = fresh().await;
            let other = show(2, "Other", vec![episode(9, 1, "o", None)]);
            save(&store, &other, &[file(9, 1, "/o")], Some(wanted)).await;
            let ours = numbered_show("Show", &[1, 2, 3, 4]);
            let files = [file(1, 1, "/a"), file(1, 2, "/b")];

            let result = save(&store, &ours, &files, Some(wanted)).await;

            assert_eq!(wanted_of(&store, 1).await, Some(wanted));
            assert_eq!(result, Some((2, wanted)));
            let rows = [
                row(1, 1, 1, Some("/a")),
                row(1, 2, 1, Some("/b")),
                row(1, 3, 0, None),
                row(1, 4, 0, None),
            ];
            assert_eq!(library_rows(&path, 1).await, rows);
            raw_exec(&path, "UPDATE episodes SET in_library = 1 WHERE number = 3").await;
            let stored = store.stored_show(tmdb(1)).await.expect("stored");
            let mut stored = stored.expect("subscribed");
            stored.library.sort();
            let library = [(1, Some("/a")), (2, Some("/b")), (3, None)].map(|(number, path)| {
                let number = EpisodeNumber::new(number);
                (SeasonNumber::new(1), number, path.map(String::from))
            });
            assert_eq!(stored.library, library);
            assert_eq!(stored.wanted, wanted);
            assert_eq!(store.stored_show(tmdb(3)).await.expect("unknown"), None);
        }
    }

    #[tokio::test]
    async fn saving_again_keeps_choice_and_paths_and_adds_new_files() {
        let day = from_date("2024-05-01");
        let all = WantedEpisodes::Everything;
        let rows = [
            (day, Some(all)),
            (all, Some(day)),
            (day, Some(from_date("2025-01-01"))),
            (day, None),
        ];
        for (first, sent) in rows {
            let (_dir, path, store) = fresh().await;
            let before = numbered_show("Show", &[1, 2, 3]);
            let files = [file(1, 1, "/a"), file(1, 2, "/b")];
            save(&store, &before, &files, Some(first)).await;
            raw_exec(&path, "UPDATE episodes SET in_library = 1 WHERE number = 3").await;

            let later = numbered_show("Show", &[1, 2, 3, 4, 5]);
            let files = [
                file(1, 1, "/other"),
                file(1, 2, "/b"),
                file(1, 3, "/c"),
                file(1, 4, "/d"),
                file(1, 9, "/e"),
            ];
            let result = save(&store, &later, &files, sent).await;

            let expected = [
                row(1, 1, 1, Some("/a")),
                row(1, 2, 1, Some("/b")),
                row(1, 3, 1, None),
                row(1, 4, 1, Some("/d")),
                row(1, 5, 0, None),
            ];
            assert_eq!(library_rows(&path, 1).await, expected, "{sent:?}");
            assert_eq!(result, Some((1, first)), "{sent:?}");
            assert_eq!(wanted_of(&store, 1).await, Some(first), "{sent:?}");
            let again = save(&store, &later, &files, sent).await;
            assert_eq!(again, Some((0, first)), "{sent:?}");
        }
    }

    #[tokio::test]
    async fn vanished_file_keeps_its_episode_in_the_library() {
        let (_dir, path, store) = fresh().await;
        let all = WantedEpisodes::Everything;
        let files = [file(1, 1, "/a"), file(1, 2, "/b")];
        save(&store, &numbered_show("Show", &[1, 2]), &files, Some(all)).await;

        let without_two = numbered_show("Show", &[1, 3]);
        let result = save(&store, &without_two, &[file(1, 3, "/c")], None).await;

        assert_eq!(
            library_rows(&path, 1).await,
            [
                row(1, 1, 1, Some("/a")),
                row(1, 2, 1, Some("/b")),
                row(1, 3, 1, Some("/c"))
            ]
        );
        assert_eq!(result, Some((1, all)));
    }

    #[tokio::test]
    async fn a_show_no_longer_stored_is_refused_without_a_choice() {
        let (_dir, path, store) = fresh().await;
        let ours = numbered_show("Show", &[1]);
        let files = [file(1, 1, "/a")];
        for deleted in [false, true] {
            if deleted {
                save(&store, &ours, &files, Some(WantedEpisodes::Everything)).await;
                assert!(store.delete_show(tmdb(1)).await.expect("delete"));
            }

            let result = save(&store, &ours, &files, None).await;

            assert_eq!(totals(&path).await, (0, 0));
            assert_eq!(result, None);
        }
    }

    #[tokio::test]
    async fn two_saves_at_once_store_the_show_once() {
        let (_dir, path, store) = fresh().await;
        let ours = numbered_show("Show", &[1, 2]);
        let files = [file(1, 1, "/a"), file(1, 2, "/b")];
        let all = Some(WantedEpisodes::Everything);

        let (one, two) = tokio::join!(
            save(&store, &ours, &files, all),
            save(&store, &ours, &files, all)
        );

        assert_eq!(one.expect("saved").0 + two.expect("saved").0, 2);
        assert_eq!(totals(&path).await, (1, 2));
    }

    const REFUSE_SECOND_EPISODE: &str = "CREATE TRIGGER refuse BEFORE INSERT ON episodes \
        WHEN NEW.number = 2 BEGIN SELECT RAISE(ABORT, 'no'); END";
    const REFUSE_SECOND_PATH: &str = "CREATE TRIGGER refuse BEFORE UPDATE OF library_path \
        ON episodes WHEN NEW.number = 2 BEGIN SELECT RAISE(ABORT, 'no'); END";

    #[tokio::test]
    async fn failed_save_changes_nothing() {
        let day = from_date("2024-05-01");
        let files = [file(1, 1, "/a"), file(1, 2, "/b")];
        let new_show = [
            "CREATE TRIGGER refuse BEFORE INSERT ON shows BEGIN SELECT RAISE(ABORT, 'no'); END",
            REFUSE_SECOND_EPISODE,
            "CREATE TRIGGER refuse BEFORE UPDATE OF wanted_from ON shows \
             BEGIN SELECT RAISE(ABORT, 'no'); END",
            REFUSE_SECOND_PATH,
        ];
        for trigger in new_show {
            let (_dir, path, store) = fresh().await;
            raw_exec(&path, trigger).await;
            let ours = numbered_show("Show", &[1, 2]);

            let result = store.save_scanned_show(&ours, &files, Some(day)).await;

            assert_eq!(totals(&path).await, (0, 0), "{trigger}");
            assert!(matches!(result, Err(CoreError::Store)), "{trigger}");
            raw_exec(&path, "DROP TRIGGER refuse").await;
            let retried = save(&store, &ours, &files, Some(day)).await;
            assert_eq!(retried, Some((2, day)), "{trigger}");
        }
        for trigger in [REFUSE_SECOND_EPISODE, REFUSE_SECOND_PATH] {
            let (_dir, path, store) = fresh().await;
            save(&store, &numbered_show("Old", &[1, 2]), &[], Some(day)).await;
            let before = episodes_of(&store, 1).await;
            raw_exec(&path, trigger).await;
            let renamed = numbered_show("New", &[1, 2, 3]);
            let all = Some(WantedEpisodes::Everything);

            let result = store.save_scanned_show(&renamed, &files, all).await;

            assert_eq!(episodes_of(&store, 1).await, before, "{trigger}");
            assert_eq!(
                library_rows(&path, 1).await,
                [row(1, 1, 0, None), row(1, 2, 0, None)],
                "{trigger}"
            );
            assert_eq!(wanted_of(&store, 1).await, Some(day), "{trigger}");
            assert!(matches!(result, Err(CoreError::Store)), "{trigger}");
            raw_exec(&path, "DROP TRIGGER refuse").await;
            let retried = save(&store, &renamed, &files, all).await;
            assert_eq!(retried, Some((2, day)), "{trigger}");
        }
    }

    #[tokio::test]
    async fn unreadable_stored_choice_fails_a_scanned_show() {
        let (_dir, path, store) = fresh().await;
        let ours = numbered_show("Show", &[1]);
        save(&store, &ours, &[], Some(WantedEpisodes::Everything)).await;
        raw_exec(&path, "UPDATE shows SET wanted_from = 'soon'").await;

        let read = store.stored_show(tmdb(1)).await;
        assert!(matches!(read, Err(CoreError::Store)), "{read:?}");
        for sent in [None, Some(WantedEpisodes::Everything)] {
            let result = store
                .save_scanned_show(&ours, &[file(1, 1, "/a")], sent)
                .await;
            assert!(matches!(result, Err(CoreError::Store)), "{result:?}");
            assert_eq!(library_rows(&path, 1).await, [row(1, 1, 0, None)]);
        }
    }

    type MovieLibraryRow = (i64, i64, i64, Option<String>);

    async fn movie_rows(path: &Path) -> Vec<MovieLibraryRow> {
        sqlx::query_as(
            "SELECT tmdb_id, in_library, direct, library_path FROM movies ORDER BY tmdb_id",
        )
        .fetch_all(&mut raw(path).await)
        .await
        .expect("rows")
    }

    fn movie_row(id: i64, in_library: i64, direct: i64, path: Option<&str>) -> MovieLibraryRow {
        (id, in_library, direct, path.map(Into::into))
    }

    async fn movie_text(path: &Path, sql: &'static str) -> String {
        sqlx::query_scalar(sql)
            .fetch_one(&mut raw(path).await)
            .await
            .expect("text")
    }

    #[tokio::test]
    async fn movie_migration_subscribes_and_puts_a_file_in_the_library() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        assert!(
            store
                .insert_movie(&movie(3, "Three", [None, None, None]))
                .await
                .expect("insert")
        );
        for (id, file) in [(1, Some("/m/a.mkv")), (2, None)] {
            store
                .migrate_movie(&movie(id, "M", [None, None, None]), file)
                .await
                .expect("migrate");
        }
        assert_eq!(
            movie_rows(&path).await,
            [
                movie_row(1, 1, 1, Some("/m/a.mkv")),
                movie_row(2, 0, 1, None),
                movie_row(3, 0, 1, None)
            ]
        );
        assert_eq!(store.library_movies().await.expect("library"), [tmdb(1)]);
    }

    #[tokio::test]
    async fn migrating_a_movie_twice_duplicates_nothing_and_keeps_the_first_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        for file in [Some("/a"), Some("/b"), None] {
            store
                .migrate_movie(&movie(1, "One", [None, None, None]), file)
                .await
                .expect("migrate");
        }
        assert_eq!(movie_rows(&path).await, [movie_row(1, 1, 1, Some("/a"))]);
    }

    #[tokio::test]
    async fn movie_migration_keeps_an_existing_subscriptions_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        assert!(subscribe_person(&store, 9, &[movie(4, "Four", [None, None, None])]).await);
        store
            .migrate_movie(&movie(4, "New title", [None, None, None]), None)
            .await
            .expect("migrate");
        assert_eq!(movie_rows(&path).await, [movie_row(4, 0, 1, None)]);
        assert_eq!(
            movie_text(&path, "SELECT title FROM movies WHERE tmdb_id = 4").await,
            "Four"
        );

        for id in [5, 6] {
            assert!(
                store
                    .insert_movie(&movie(id, "M", [None, None, None]))
                    .await
                    .expect("insert")
            );
        }
        assert!(claim_movie(&store, 5, 'e', 7).await);
        store
            .migrate_movie(&movie(5, "M", [None, None, None]), Some("/m/e.mkv"))
            .await
            .expect("migrate");
        assert_eq!(
            movie_rows(&path)
                .await
                .into_iter()
                .filter(|row| row.0 == 5)
                .collect::<Vec<_>>(),
            [movie_row(5, 1, 1, Some("/m/e.mkv"))]
        );
        assert_eq!(
            movie_text(&path, "SELECT torrent_hash FROM movies WHERE tmdb_id = 5").await,
            infohash('e').as_str()
        );
        assert!(!mark_movie(&store, 5, 'e').await);

        assert!(claim_movie(&store, 6, 'f', 7).await);
        assert!(mark_movie(&store, 6, 'f').await);
        store
            .migrate_movie(&movie(6, "M", [None, None, None]), Some("/m/f.mkv"))
            .await
            .expect("migrate");
        assert_eq!(
            movie_rows(&path)
                .await
                .into_iter()
                .filter(|row| row.0 == 6)
                .collect::<Vec<_>>(),
            [movie_row(6, 1, 1, None)]
        );
    }

    #[tokio::test]
    async fn failed_movie_migration_changes_nothing() {
        let update_refused = "CREATE TRIGGER refuse BEFORE UPDATE OF library_path ON movies \
                              BEGIN SELECT RAISE(ABORT, 'no'); END";
        let rows = [
            ("library update refused", update_refused, None, 7, vec![]),
            (
                "existing kept",
                update_refused,
                Some(8),
                8,
                vec![movie_row(8, 0, 0, None)],
            ),
            (
                "insert refused",
                "CREATE TRIGGER refuse BEFORE INSERT ON movies \
                 BEGIN SELECT RAISE(ABORT, 'no'); END",
                None,
                7,
                vec![],
            ),
        ];
        for (name, trigger, covered, id, expected) in rows {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("db.sqlite");
            let store = open_in(&dir).await;
            if let Some(covered) = covered {
                assert!(
                    subscribe_person(&store, 9, &[movie(covered, "C", [None, None, None])]).await,
                    "{name}"
                );
            }
            raw_exec(&path, trigger).await;
            let result = store
                .migrate_movie(&movie(id, "M", [None, None, None]), Some("/a"))
                .await;
            assert!(matches!(result, Err(CoreError::Store)), "{name}");
            assert_eq!(movie_rows(&path).await, expected, "{name}");
        }
    }

    #[tokio::test]
    async fn movie_library_path_schema_change_keeps_existing_movies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0017").await;
        raw_exec(
            &path,
            &format!(
                "INSERT INTO movies (tmdb_id, title, in_library) VALUES (1, 'In', 1); \
                 INSERT INTO movies (tmdb_id, title, searched_at, torrent_hash) \
                 VALUES (2, 'Claimed', 5, '{}'); \
                 INSERT INTO movies (tmdb_id, title) VALUES (3, 'Plain')",
                "a".repeat(40)
            ),
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");
        assert_eq!(
            movie_rows(&path).await,
            [
                movie_row(1, 1, 1, None),
                movie_row(2, 0, 1, None),
                movie_row(3, 0, 1, None)
            ]
        );
        assert_eq!(store.library_movies().await.expect("library"), [tmdb(1)]);
        assert_eq!(movie_ids(&store).await, [2, 1, 3]);
        assert_eq!(
            store.movie_searches().await.expect("searches"),
            [(tmdb(2), at(5, SearchOutcome::Sent(infohash('a'))))]
        );

        for (id, title, file) in [(1, "In", "/x"), (3, "Plain", "/z")] {
            store
                .migrate_movie(&movie(id, title, [None, None, None]), Some(file))
                .await
                .expect("migrate");
        }
        assert_eq!(
            movie_rows(&path).await,
            [
                movie_row(1, 1, 1, None),
                movie_row(2, 0, 1, None),
                movie_row(3, 1, 1, Some("/z"))
            ]
        );
    }

    #[tokio::test]
    async fn unsubscribe_removes_only_that_shows_episodes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        for id in [1, 2] {
            let episodes = vec![episode(1, 1, "a", None), episode(1, 2, "b", None)];
            store
                .insert_show(&show(id, "Show", episodes))
                .await
                .expect("insert");
        }
        assert!(store.delete_show(tmdb(1)).await.expect("delete"));
        let path = dir.path().join("db.sqlite");
        assert_eq!(
            count(&path, "SELECT COUNT(*) FROM episodes WHERE show_id = 1").await,
            0
        );
        assert_eq!(
            count(&path, "SELECT COUNT(*) FROM episodes WHERE show_id = 2").await,
            2
        );
        assert!(!store.delete_show(tmdb(9)).await.expect("unknown"));
    }

    #[tokio::test]
    async fn round_trip_and_library_flag() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let mut dated = show(7, "Dated", vec![episode(1, 1, "a", Some("2008-01-20"))]);
        dated.summary.first_air_date = AirDate::parse("2008-01-20");
        dated.summary.poster_url = Some("https://img/p.jpg".into());
        let undated = show(5, "Same", vec![episode(1, 1, "b", None)]);
        let tied = show(3, "Same", vec![]);
        for s in [&dated, &undated, &tied] {
            store.insert_show(s).await.expect("insert");
        }
        let expected = [&dated, &tied, &undated].map(|s| s.summary.clone());
        assert_eq!(store.list_shows().await.expect("list"), expected);
        assert_eq!(
            episodes_of(&store, 7).await,
            Some(vec![(dated.episodes[0].clone(), false)])
        );
        raw_exec(
            &dir.path().join("db.sqlite"),
            "UPDATE episodes SET in_library = 1 WHERE show_id = 5",
        )
        .await;
        assert_eq!(
            episodes_of(&store, 5).await,
            Some(vec![(undated.episodes[0].clone(), true)])
        );
    }

    #[tokio::test]
    async fn corrupt_rows_are_store_errors() {
        const SHOW: &str = "INSERT INTO shows (tmdb_id, title) VALUES (1, 's'); ";
        const EP: &str = "INSERT INTO episodes (show_id, season, number, title";
        let cases = [
            ("INSERT INTO shows (tmdb_id, title) VALUES (0, 's')", false),
            ("INSERT INTO shows (tmdb_id, title) VALUES (-1, 's')", false),
            (
                "INSERT INTO shows (tmdb_id, title) VALUES (4294967296, 's')",
                false,
            ),
            (
                "INSERT INTO shows (tmdb_id, title, first_air_date) VALUES (1, 's', '2024-13-01')",
                false,
            ),
            (&format!("{SHOW}{EP}) VALUES (1, -1, 1, 't')"), true),
            (&format!("{SHOW}{EP}) VALUES (1, 65536, 1, 't')"), true),
            (&format!("{SHOW}{EP}) VALUES (1, 1, -1, 't')"), true),
            (&format!("{SHOW}{EP}) VALUES (1, 1, 65536, 't')"), true),
            (
                &format!("{SHOW}{EP}, air_date) VALUES (1, 1, 1, 't', 'soon')"),
                true,
            ),
            (
                &format!("{SHOW}{EP}, in_library) VALUES (1, 1, 1, 't', 2)"),
                true,
            ),
        ];
        for (sql, reads_episodes) in cases {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = open_in(&dir).await;
            raw_exec(
                &dir.path().join("db.sqlite"),
                &format!("PRAGMA ignore_check_constraints = ON; {sql}"),
            )
            .await;
            let read = if reads_episodes {
                store.show_episodes(tmdb(1)).await.map(drop)
            } else {
                store.list_shows().await.map(drop)
            };
            assert!(matches!(read, Err(CoreError::Store)), "{sql}");
        }
    }

    #[tokio::test]
    async fn origin_country_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let mut with = show(1, "A", vec![]);
        with.summary.origin_country = CountryCode::parse("GB");
        store.insert_show(&with).await.expect("insert");
        store
            .insert_show(&show(2, "B", vec![]))
            .await
            .expect("insert");
        let listed = store.list_shows().await.expect("list");
        let codes: Vec<_> = listed.iter().map(|s| s.origin_country.clone()).collect();
        assert_eq!(codes, [CountryCode::parse("gb"), None]);
    }

    #[tokio::test]
    async fn corrupt_origin_country_is_a_store_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        raw_exec(
            &dir.path().join("db.sqlite"),
            "INSERT INTO shows (tmdb_id, title, origin_country) VALUES (1, 's', 'usa')",
        )
        .await;
        assert!(matches!(store.list_shows().await, Err(CoreError::Store)));
    }

    fn infohash(c: char) -> InfoHash {
        InfoHash::parse(&c.to_string().repeat(40)).expect("hash")
    }

    fn at(seconds: i64, outcome: SearchOutcome) -> LastSearch {
        LastSearch {
            at: seconds,
            outcome,
            import_error: None,
        }
    }

    async fn store_with_episodes(dir: &tempfile::TempDir) -> Sqlite {
        let store = open_in(dir).await;
        let episodes = vec![episode(1, 1, "a", None), episode(1, 2, "b", None)];
        store
            .insert_show(&show(1, "Show", episodes))
            .await
            .expect("insert");
        store
    }

    fn s1() -> SeasonNumber {
        SeasonNumber::new(1)
    }

    fn e1() -> EpisodeNumber {
        EpisodeNumber::new(1)
    }

    fn e2() -> EpisodeNumber {
        EpisodeNumber::new(2)
    }

    async fn searches_of(store: &Sqlite) -> Vec<(SeasonNumber, EpisodeNumber, LastSearch)> {
        store.searches(tmdb(1)).await.expect("searches")
    }

    #[tokio::test]
    async fn last_search_round_trips_each_outcome() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        store
            .insert_show(&show(2, "Other", vec![episode(1, 1, "o", None)]))
            .await
            .expect("insert");
        assert_eq!(searches_of(&store).await, []);
        let failed = at(10, SearchOutcome::Failed);
        store
            .record_search(tmdb(1), s1(), e1(), &failed)
            .await
            .expect("record");
        assert_eq!(searches_of(&store).await, [(s1(), e1(), failed)]);
        let not_found = at(20, SearchOutcome::NotFound);
        store
            .record_search(tmdb(1), s1(), e1(), &not_found)
            .await
            .expect("record");
        let sent = at(30, SearchOutcome::Sent(infohash('a')));
        assert!(
            store
                .claim_download(tmdb(1), s1(), e2(), &infohash('a'), 30)
                .await
                .expect("claim")
        );
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), not_found), (s1(), e2(), sent)]
        );
        assert_eq!(store.searches(tmdb(2)).await.expect("other"), []);
    }

    #[tokio::test]
    async fn claimed_episode_is_never_overwritten() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        let first = infohash('a');
        assert!(
            store
                .claim_download(tmdb(1), s1(), e1(), &first, 10)
                .await
                .expect("claim")
        );
        let claimed = [(s1(), e1(), at(10, SearchOutcome::Sent(first)))];
        for outcome in [SearchOutcome::NotFound, SearchOutcome::Failed] {
            store
                .record_search(tmdb(1), s1(), e1(), &at(20, outcome))
                .await
                .expect("record");
            assert_eq!(searches_of(&store).await, claimed);
        }
        assert!(
            !store
                .claim_download(tmdb(1), s1(), e1(), &infohash('b'), 30)
                .await
                .expect("second claim")
        );
        assert_eq!(searches_of(&store).await, claimed);
    }

    #[tokio::test]
    async fn claim_of_an_episode_in_the_library_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        let not_found = at(10, SearchOutcome::NotFound);
        store
            .record_search(tmdb(1), s1(), e1(), &not_found)
            .await
            .expect("record");
        raw_exec(
            &dir.path().join("db.sqlite"),
            "UPDATE episodes SET in_library = 1",
        )
        .await;
        let claimed = store
            .claim_download(tmdb(1), s1(), e1(), &infohash('a'), 30)
            .await
            .expect("claim");
        assert_eq!(
            (claimed, searches_of(&store).await),
            (false, vec![(s1(), e1(), not_found)])
        );
    }

    #[tokio::test]
    async fn released_claim_is_failed_and_claimable_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        let hash = infohash('a');
        store
            .claim_download(tmdb(1), s1(), e1(), &hash, 10)
            .await
            .expect("claim");
        store
            .release_download(tmdb(1), s1(), e1(), &hash, 20)
            .await
            .expect("release");
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), at(20, SearchOutcome::Failed))]
        );
        assert!(
            store
                .claim_download(tmdb(1), s1(), e1(), &infohash('b'), 30)
                .await
                .expect("claim again")
        );
    }

    #[tokio::test]
    async fn release_with_another_hash_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        store
            .claim_download(tmdb(1), s1(), e1(), &infohash('a'), 10)
            .await
            .expect("claim");
        store
            .release_download(tmdb(1), s1(), e1(), &infohash('b'), 20)
            .await
            .expect("release");
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), at(10, SearchOutcome::Sent(infohash('a'))))]
        );
    }

    fn sent_with(hash: char, error: Option<&str>) -> LastSearch {
        LastSearch {
            import_error: error.map(str::to_owned),
            ..at(10, SearchOutcome::Sent(infohash(hash)))
        }
    }

    async fn claim(store: &Sqlite, show: u32, season: u16, number: u16, hash: char) {
        let claimed = store
            .claim_download(
                tmdb(show),
                SeasonNumber::new(season),
                EpisodeNumber::new(number),
                &infohash(hash),
                10,
            )
            .await
            .expect("claim");
        assert!(claimed);
    }

    async fn in_library(store: &Sqlite, show: u32) -> Vec<bool> {
        let episodes = store.show_episodes(tmdb(show)).await.expect("episodes");
        episodes
            .expect("stored")
            .into_iter()
            .map(|(_, in_library)| in_library)
            .collect()
    }

    #[tokio::test]
    async fn release_leaves_an_imported_episode_alone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        claim(&store, 1, 1, 1, 'a').await;
        store
            .mark_imported(tmdb(1), s1(), e1(), &infohash('a'))
            .await
            .expect("import");
        store
            .release_download(tmdb(1), s1(), e1(), &infohash('a'), 20)
            .await
            .expect("release");
        assert_eq!(in_library(&store, 1).await, [true, false]);
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), sent_with('a', None))]
        );
    }

    #[tokio::test]
    async fn imported_episode_is_in_the_library_and_its_error_cleared() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        claim(&store, 1, 1, 1, 'a').await;
        store
            .record_import_failure(tmdb(1), s1(), e1(), &infohash('a'), "x")
            .await
            .expect("record");
        let imported = store
            .mark_imported(tmdb(1), s1(), e1(), &infohash('a'))
            .await
            .expect("import");
        assert!(imported);
        assert_eq!(in_library(&store, 1).await, [true, false]);
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), sent_with('a', None))]
        );
        store
            .record_import_failure(tmdb(1), s1(), e1(), &infohash('a'), "late")
            .await
            .expect("record");
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), sent_with('a', None))]
        );
    }

    async fn import(
        store: &Sqlite,
        season: u16,
        number: u16,
        hash: char,
    ) -> Result<bool, CoreError> {
        store
            .mark_imported(
                tmdb(1),
                SeasonNumber::new(season),
                EpisodeNumber::new(number),
                &infohash(hash),
            )
            .await
    }

    #[tokio::test]
    async fn import_under_another_hash_or_of_an_imported_episode_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        claim(&store, 1, 1, 1, 'a').await;
        assert!(!import(&store, 1, 1, 'b').await.expect("other hash"));
        assert_eq!(in_library(&store, 1).await, [false, false]);
        assert!(!import(&store, 1, 2, 'a').await.expect("unclaimed"));
        assert!(!import(&store, 1, 9, 'a').await.expect("unknown"));
        assert!(
            !store
                .mark_imported(tmdb(9), s1(), e1(), &infohash('a'))
                .await
                .expect("unknown show")
        );
        assert_eq!(in_library(&store, 1).await, [false, false]);
        assert!(import(&store, 1, 1, 'a').await.expect("import"));
        assert!(!import(&store, 1, 1, 'a').await.expect("again"));
        assert_eq!(in_library(&store, 1).await, [true, false]);
    }

    #[tokio::test]
    async fn import_result_touches_only_its_episode() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let episodes = vec![
            episode(1, 1, "a", None),
            episode(1, 2, "b", None),
            episode(2, 1, "c", None),
        ];
        store
            .insert_show(&show(1, "One", episodes))
            .await
            .expect("insert");
        store
            .insert_show(&show(2, "Two", vec![episode(1, 1, "d", None)]))
            .await
            .expect("insert");
        for (show, season, number) in [(1, 1, 1), (1, 1, 2), (1, 2, 1), (2, 1, 1)] {
            claim(&store, show, season, number, 'a').await;
        }
        let hash = infohash('a');
        store
            .record_import_failure(tmdb(1), s1(), e1(), &hash, "x")
            .await
            .expect("record");
        assert!(
            store
                .mark_imported(tmdb(1), s1(), e1(), &hash)
                .await
                .expect("import")
        );
        store
            .record_import_failure(tmdb(1), s1(), e2(), &hash, "y")
            .await
            .expect("record");
        let errors = |last: Vec<(SeasonNumber, EpisodeNumber, LastSearch)>| {
            last.into_iter()
                .map(|(_, _, last)| last.import_error)
                .collect::<Vec<_>>()
        };
        assert_eq!(in_library(&store, 1).await, [true, false, false]);
        assert_eq!(in_library(&store, 2).await, [false]);
        assert_eq!(
            errors(searches_of(&store).await),
            [None, Some("y".to_owned()), None]
        );
        assert_eq!(errors(store.searches(tmdb(2)).await.expect("two")), [None]);
    }

    #[tokio::test]
    async fn import_error_is_read_with_its_claim() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        claim(&store, 1, 1, 1, 'a').await;
        let error = "could not copy into the Library: Input/output error (os error 5)";
        store
            .record_import_failure(tmdb(1), s1(), e1(), &infohash('a'), error)
            .await
            .expect("record");
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), sent_with('a', Some(error)))]
        );
    }

    #[tokio::test]
    async fn failure_under_another_hash_is_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        claim(&store, 1, 1, 1, 'a').await;
        for (number, hash) in [(e1(), 'b'), (e2(), 'a')] {
            store
                .record_import_failure(tmdb(1), s1(), number, &infohash(hash), "x")
                .await
                .expect("record");
        }
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), sent_with('a', None))]
        );
        assert_eq!(
            count(
                &dir.path().join("db.sqlite"),
                "SELECT COUNT(*) FROM episodes WHERE import_error IS NOT NULL"
            )
            .await,
            0
        );
    }

    #[tokio::test]
    async fn release_and_new_claim_start_without_the_old_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        claim(&store, 1, 1, 1, 'a').await;
        store
            .record_import_failure(tmdb(1), s1(), e1(), &infohash('a'), "x")
            .await
            .expect("record");
        store
            .release_download(tmdb(1), s1(), e1(), &infohash('a'), 20)
            .await
            .expect("release");
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), at(20, SearchOutcome::Failed))]
        );
        claim(&store, 1, 1, 1, 'b').await;
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), sent_with('b', None))]
        );
        store
            .record_import_failure(tmdb(1), s1(), e1(), &infohash('b'), "y")
            .await
            .expect("record");
        raw_exec(
            &dir.path().join("db.sqlite"),
            "UPDATE episodes SET torrent_hash = NULL",
        )
        .await;
        claim(&store, 1, 1, 1, 'c').await;
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), sent_with('c', None))]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_claims_have_exactly_one_winner() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(8));
        let tasks: Vec<_> = "01234567"
            .chars()
            .map(|c| {
                let store = store.clone();
                let barrier = Arc::clone(&barrier);
                tokio::spawn(async move {
                    let hash = infohash(c);
                    barrier.wait().await;
                    store
                        .claim_download(tmdb(1), s1(), e1(), &hash, 10)
                        .await
                        .map(|won| (won, hash))
                })
            })
            .collect();
        let mut winners = Vec::new();
        for task in tasks {
            let (won, hash) = task.await.expect("join").expect("claim");
            if won {
                winners.push(hash);
            }
        }
        assert_eq!(winners.len(), 1);
        let stored = searches_of(&store).await;
        assert_eq!(
            stored,
            [(s1(), e1(), at(10, SearchOutcome::Sent(winners.remove(0))))]
        );
    }

    #[tokio::test]
    async fn recording_an_unknown_episode_is_a_no_op() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        let missing = EpisodeNumber::new(9);
        store
            .record_search(tmdb(1), s1(), missing, &at(10, SearchOutcome::NotFound))
            .await
            .expect("unknown episode");
        store
            .record_search(tmdb(9), s1(), e1(), &at(10, SearchOutcome::NotFound))
            .await
            .expect("unknown show");
        assert!(
            !store
                .claim_download(tmdb(1), s1(), missing, &infohash('a'), 10)
                .await
                .expect("claim")
        );
        store
            .release_download(tmdb(1), s1(), missing, &infohash('a'), 10)
            .await
            .expect("release");
        assert_eq!(
            count(
                &dir.path().join("db.sqlite"),
                "SELECT COUNT(*) FROM episodes WHERE searched_at IS NOT NULL"
            )
            .await,
            0
        );
    }

    #[tokio::test]
    async fn recording_a_sent_search_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        let sent = at(10, SearchOutcome::Sent(infohash('a')));
        let result = store.record_search(tmdb(1), s1(), e1(), &sent).await;
        assert!(matches!(result, Err(CoreError::Store)));
        assert_eq!(searches_of(&store).await, []);
    }

    #[tokio::test]
    async fn unsubscribe_removes_the_searches() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        store
            .claim_download(tmdb(1), s1(), e1(), &infohash('a'), 10)
            .await
            .expect("claim");
        assert!(store.delete_show(tmdb(1)).await.expect("delete"));
        assert_eq!(searches_of(&store).await, []);
        assert_eq!(
            count(
                &dir.path().join("db.sqlite"),
                "SELECT COUNT(*) FROM episodes"
            )
            .await,
            0
        );
    }

    #[tokio::test]
    async fn corrupt_search_rows_are_store_errors() {
        let cases = [
            "torrent_hash = 'not-a-hash'",
            "search_failed = 2",
            "torrent_hash = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', search_failed = 1",
            "season = -1",
            "number = number + 70000",
        ];
        for set in cases {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = store_with_episodes(&dir).await;
            raw_exec(
                &dir.path().join("db.sqlite"),
                &format!("PRAGMA ignore_check_constraints = ON; UPDATE episodes SET searched_at = 1, {set}"),
            )
            .await;
            let read = store.searches(tmdb(1)).await;
            assert!(matches!(read, Err(CoreError::Store)), "{set}");
        }
    }

    type Key = (SeasonNumber, EpisodeNumber);

    fn key(season: u16, number: u16) -> Key {
        (SeasonNumber::new(season), EpisodeNumber::new(number))
    }

    async fn marked(store: &Sqlite, user: UserId, show: u32) -> Vec<Key> {
        let mut keys = store.watched(user, tmdb(show)).await.expect("watched");
        keys.sort();
        keys
    }

    async fn mark(store: &Sqlite, user: UserId, show: u32, keys: &[Key]) {
        store
            .mark_watched(user, tmdb(show), keys)
            .await
            .expect("mark");
    }

    #[tokio::test]
    async fn watched_marks_are_per_user_and_per_show() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        mark(&store, alice, 1, &[key(1, 1), key(1, 2)]).await;
        mark(&store, alice, 2, &[key(1, 1)]).await;
        mark(&store, bob, 1, &[key(2, 1)]).await;
        assert_eq!(marked(&store, alice, 1).await, [key(1, 1), key(1, 2)]);
        assert_eq!(marked(&store, bob, 1).await, [key(2, 1)]);
        assert_eq!(marked(&store, alice, 2).await, [key(1, 1)]);
    }

    #[tokio::test]
    async fn marking_twice_keeps_one_mark() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        mark(&store, alice, 1, &[key(1, 1)]).await;
        mark(&store, alice, 1, &[key(1, 1)]).await;
        let path = dir.path().join("db.sqlite");
        assert_eq!(count(&path, "SELECT COUNT(*) FROM watched").await, 1);
    }

    #[tokio::test]
    async fn unmarking_removes_only_those_marks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        mark(&store, alice, 1, &[key(1, 1), key(1, 2), key(2, 1)]).await;
        mark(&store, bob, 1, &[key(1, 1), key(1, 2)]).await;
        mark(&store, alice, 2, &[key(1, 1)]).await;
        for _ in 0..2 {
            store
                .unmark_watched(alice, tmdb(1), &[key(1, 1)])
                .await
                .expect("unmark");
            assert_eq!(marked(&store, alice, 1).await, [key(1, 2), key(2, 1)]);
            assert_eq!(marked(&store, alice, 2).await, [key(1, 1)]);
            assert_eq!(marked(&store, bob, 1).await, [key(1, 1), key(1, 2)]);
        }
    }

    #[tokio::test]
    async fn removing_a_user_removes_their_marks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        mark(&store, alice, 1, &[key(1, 1)]).await;
        mark(&store, bob, 1, &[key(1, 1)]).await;
        assert!(store.delete_user(alice).await.expect("delete"));
        let path = dir.path().join("db.sqlite");
        assert_eq!(count(&path, "SELECT COUNT(*) FROM watched").await, 1);
        assert_eq!(marked(&store, bob, 1).await, [key(1, 1)]);
    }

    #[tokio::test]
    async fn unsubscribing_keeps_watched_marks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        store
            .insert_show(&show(1, "Show", vec![episode(1, 1, "a", None)]))
            .await
            .expect("insert");
        mark(&store, alice, 1, &[key(1, 1)]).await;
        assert!(store.delete_show(tmdb(1)).await.expect("delete"));
        assert_eq!(marked(&store, alice, 1).await, [key(1, 1)]);
        store
            .insert_show(&show(1, "Show", vec![episode(1, 1, "a", None)]))
            .await
            .expect("insert again");
        assert_eq!(marked(&store, alice, 1).await, [key(1, 1)]);
    }

    #[tokio::test]
    async fn a_mark_needs_an_existing_user() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let result = store
            .mark_watched(UserId::new(99), tmdb(1), &[key(1, 1)])
            .await;
        assert!(matches!(result, Err(CoreError::Store)));
        let path = dir.path().join("db.sqlite");
        assert_eq!(count(&path, "SELECT COUNT(*) FROM watched").await, 0);
    }

    #[tokio::test]
    async fn corrupt_watched_row_is_a_store_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let sql = format!(
            "INSERT INTO watched VALUES ({0}, 1, -1, 1), ({0}, 2, 1, -1)",
            alice.get()
        );
        raw_exec(&dir.path().join("db.sqlite"), &sql).await;
        for show in [1, 2] {
            let read = store.watched(alice, tmdb(show)).await;
            assert!(matches!(read, Err(CoreError::Store)), "show {show}");
        }
    }

    #[tokio::test]
    async fn last_run_round_trips_per_job_and_survives_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        store.set_last_run(Job::Search, 10).await.expect("search");
        store.set_last_run(Job::Refresh, 20).await.expect("refresh");
        store
            .set_last_run(Job::MovieRefresh, 40)
            .await
            .expect("movie refresh");
        store
            .set_last_run(Job::ArtistRefresh, 50)
            .await
            .expect("artist refresh");
        drop(store);
        let store = open_in(&dir).await;
        assert_eq!(store.last_run(Job::Search).await.expect("read"), Some(10));
        assert_eq!(store.last_run(Job::Refresh).await.expect("read"), Some(20));
        assert_eq!(
            store.last_run(Job::MovieRefresh).await.expect("read"),
            Some(40)
        );
        assert_eq!(
            store.last_run(Job::ArtistRefresh).await.expect("read"),
            Some(50)
        );
        store
            .set_last_run(Job::Search, 30)
            .await
            .expect("overwrite");
        assert_eq!(store.last_run(Job::Search).await.expect("read"), Some(30));
        assert_eq!(store.last_run(Job::Refresh).await.expect("read"), Some(20));
    }

    #[tokio::test]
    async fn unknown_job_has_no_last_run() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        for job in [
            Job::Refresh,
            Job::MovieRefresh,
            Job::ArtistRefresh,
            Job::Search,
        ] {
            assert_eq!(store.last_run(job).await.expect("read"), None);
        }
    }

    fn date(text: &str) -> AirDate {
        AirDate::parse(text).expect("date")
    }

    fn movie(id: u32, title: &str, dates: [Option<&str>; 3]) -> Movie {
        let [release, digital, physical] = dates.map(|d| d.map(date));
        Movie {
            summary: MovieSummary {
                id: tmdb(id),
                title: title.into(),
                release_date: release,
                poster_url: release.map(|_| format!("https://image/{id}.jpg")),
            },
            digital_release: digital,
            physical_release: physical,
        }
    }

    async fn movie_ids(store: &Sqlite) -> Vec<u32> {
        store
            .list_movies()
            .await
            .expect("list")
            .iter()
            .map(|m| m.summary.id.get())
            .collect()
    }

    async fn migrate_before(dir: &tempfile::TempDir, prefix: &str) -> std::path::PathBuf {
        let before = dir.path().join("before");
        std::fs::create_dir(&before).expect("mkdir");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        for entry in std::fs::read_dir(source).expect("read migrations") {
            let entry = entry.expect("entry");
            if entry.file_name().to_string_lossy().as_ref() < prefix {
                std::fs::copy(entry.path(), before.join(entry.file_name())).expect("copy");
            }
        }
        let path = dir.path().join("db.sqlite");
        let mut conn = raw(&path).await;
        sqlx::migrate::Migrator::new(before.as_path())
            .await
            .expect("migrator")
            .run(&mut conn)
            .await
            .expect("migrate");
        path
    }

    #[tokio::test]
    async fn movies_migration_keeps_existing_data() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0008").await;
        raw_exec(
            &path,
            "INSERT INTO shows (tmdb_id, title, first_air_date) VALUES (1, 'Old', '2020-01-02'); \
             INSERT INTO episodes (show_id, season, number, title, air_date) \
             VALUES (1, 1, 1, 'Pilot', '2020-01-02')",
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");
        let shows = store.list_shows().await.expect("shows");
        let titles: Vec<_> = shows.iter().map(|show| show.title.as_str()).collect();
        assert_eq!(titles, ["Old"]);
        assert_eq!(
            episodes_of(&store, 1).await,
            Some(vec![(episode(1, 1, "Pilot", Some("2020-01-02")), false)])
        );
        let movies = [
            movie(
                3,
                "Full",
                [Some("2021-03-01"), Some("2021-06-01"), Some("2021-07-01")],
            ),
            movie(2, "Bare", [None, None, None]),
        ];
        for movie in &movies {
            assert!(store.insert_movie(movie).await.expect("insert"));
        }
        drop(store);
        let store = Sqlite::open(&path).await.expect("reopen");
        let [full, bare] = movies;
        assert_eq!(store.list_movies().await.expect("list"), [bare, full]);
    }

    #[tokio::test]
    async fn subscribing_to_a_movie_twice_creates_no_duplicate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let first = movie(1, "First", [Some("2021-03-01"), None, None]);
        let second = movie(1, "Second", [None, Some("2022-01-01"), None]);
        assert!(store.insert_movie(&first).await.expect("first"));
        assert!(!store.insert_movie(&second).await.expect("second"));
        assert_eq!(store.list_movies().await.expect("list"), [first]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_movie_subscribes_store_it_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = Sqlite::open(&path).await.expect("open");
        let barrier = Arc::new(tokio::sync::Barrier::new(8));
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let store = store.clone();
                let barrier = Arc::clone(&barrier);
                tokio::spawn(async move {
                    let movie = movie(1, "Movie", [None, None, None]);
                    barrier.wait().await;
                    store.insert_movie(&movie).await
                })
            })
            .collect();
        let mut created = Vec::new();
        for task in tasks {
            created.push(task.await.expect("join").expect("insert"));
        }
        assert_eq!(created.iter().filter(|created| **created).count(), 1);
        assert_eq!(created.iter().filter(|created| !**created).count(), 7);
        assert_eq!(count(&path, "SELECT COUNT(*) FROM movies").await, 1);
    }

    #[tokio::test]
    async fn movies_listed_by_title_then_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        for (id, title) in [(3, "Alpha"), (2, "Alpha"), (1, "Zulu")] {
            let movie = movie(id, title, [None, None, None]);
            assert!(store.insert_movie(&movie).await.expect("insert"));
        }
        assert_eq!(movie_ids(&store).await, [2, 3, 1]);
    }

    #[tokio::test]
    async fn movie_update_changes_only_that_movie() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = Sqlite::open(&path).await.expect("open");
        let a = movie(1, "A", [Some("2021-03-01"), None, Some("2021-07-01")]);
        let b = movie(2, "B", [None, Some("2022-01-01"), None]);
        for movie in [&a, &b] {
            assert!(store.insert_movie(movie).await.expect("insert"));
        }
        let a2 = movie(1, "A2", [Some("2021-03-02"), Some("2021-09-01"), None]);
        assert!(store.update_movie(&a2).await.expect("update"));
        assert_eq!(store.list_movies().await.expect("list"), [a2, b.clone()]);
        let unknown = movie(9, "Nobody", [None, None, None]);
        assert!(!store.update_movie(&unknown).await.expect("unknown"));
        assert_eq!(movie_ids(&store).await, [1, 2]);
        assert_eq!(count(&path, "SELECT COUNT(*) FROM movies").await, 2);
    }

    #[tokio::test]
    async fn unreadable_movie_date_is_a_store_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = Sqlite::open(&path).await.expect("open");
        for id in [1, 2] {
            let movie = movie(id, "M", [None, None, None]);
            store.insert_movie(&movie).await.expect("insert");
        }
        raw_exec(
            &path,
            "UPDATE movies SET digital_release = 'soon' WHERE tmdb_id = 1",
        )
        .await;
        assert!(matches!(store.list_movies().await, Err(CoreError::Store)));
        raw_exec(
            &path,
            "UPDATE movies SET digital_release = NULL WHERE tmdb_id = 1; \
             UPDATE movies SET physical_release = 'soon' WHERE tmdb_id = 2",
        )
        .await;
        assert!(matches!(store.list_movies().await, Err(CoreError::Store)));
    }

    async fn store_with_movies(ids: &[u32]) -> (tempfile::TempDir, std::path::PathBuf, Sqlite) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = Sqlite::open(&path).await.expect("open");
        for &id in ids {
            let movie = movie(id, "M", [None, None, None]);
            assert!(store.insert_movie(&movie).await.expect("insert"));
        }
        (dir, path, store)
    }

    async fn claim_movie(store: &Sqlite, id: u32, hash: char, at: i64) -> bool {
        store
            .claim_movie_download(tmdb(id), &infohash(hash), at)
            .await
            .expect("claim")
    }

    async fn movie_searches_sorted(store: &Sqlite) -> Vec<(u32, LastSearch)> {
        let mut found: Vec<_> = store
            .movie_searches()
            .await
            .expect("searches")
            .into_iter()
            .map(|(id, last)| (id.get(), last))
            .collect();
        found.sort_by_key(|(id, _)| *id);
        found
    }

    #[tokio::test]
    async fn movie_searches_migration_keeps_existing_movies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0009").await;
        raw_exec(
            &path,
            "INSERT INTO movies (tmdb_id, title) VALUES (1, 'Old')",
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");
        assert_eq!(
            store.list_movies().await.expect("list"),
            [movie(1, "Old", [None, None, None])]
        );
        assert_eq!(movie_searches_sorted(&store).await, []);
        let unset = count(
            &path,
            "SELECT COUNT(*) FROM movies WHERE search_failed IS NULL",
        )
        .await;
        assert_eq!(unset, 0);
        assert!(claim_movie(&store, 1, 'a', 5).await);
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(1, at(5, SearchOutcome::Sent(infohash('a'))))]
        );
    }

    #[tokio::test]
    async fn movie_last_search_round_trips_each_outcome() {
        let (_dir, _path, store) = store_with_movies(&[1, 2, 3, 4]).await;
        store
            .record_movie_search(tmdb(1), &at(10, SearchOutcome::NotFound))
            .await
            .expect("record");
        store
            .record_movie_search(tmdb(2), &at(20, SearchOutcome::Failed))
            .await
            .expect("record");
        assert!(claim_movie(&store, 3, 'a', 30).await);
        assert_eq!(
            movie_searches_sorted(&store).await,
            [
                (1, at(10, SearchOutcome::NotFound)),
                (2, at(20, SearchOutcome::Failed)),
                (3, at(30, SearchOutcome::Sent(infohash('a')))),
            ]
        );
    }

    #[tokio::test]
    async fn writes_to_an_unknown_movie_change_nothing() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        for outcome in [SearchOutcome::NotFound, SearchOutcome::Failed] {
            store
                .record_movie_search(tmdb(99), &at(5, outcome))
                .await
                .expect("record");
        }
        assert!(!claim_movie(&store, 99, 'a', 5).await);
        store
            .release_movie_download(tmdb(99), &infohash('a'), 5)
            .await
            .expect("release");
        assert_eq!(count(&path, "SELECT COUNT(*) FROM movies").await, 0);
        assert_eq!(movie_searches_sorted(&store).await, []);
    }

    #[tokio::test]
    async fn recording_a_sent_movie_search_is_a_store_error() {
        let (_dir, _path, store) = store_with_movies(&[1]).await;
        assert!(claim_movie(&store, 1, 'a', 5).await);
        let result = store
            .record_movie_search(tmdb(1), &at(9, SearchOutcome::Sent(infohash('b'))))
            .await;
        assert!(matches!(result, Err(CoreError::Store)));
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(1, at(5, SearchOutcome::Sent(infohash('a'))))]
        );
    }

    #[tokio::test]
    async fn claimed_movie_is_never_overwritten() {
        let (_dir, _path, store) = store_with_movies(&[1]).await;
        assert!(claim_movie(&store, 1, 'a', 5).await);
        store
            .record_movie_search(tmdb(1), &at(9, SearchOutcome::NotFound))
            .await
            .expect("record");
        assert!(!claim_movie(&store, 1, 'b', 12).await);
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(1, at(5, SearchOutcome::Sent(infohash('a'))))]
        );
    }

    #[tokio::test]
    async fn claim_of_a_movie_in_the_library_is_refused() {
        let (_dir, path, store) = store_with_movies(&[1]).await;
        let not_found = at(10, SearchOutcome::NotFound);
        store
            .record_movie_search(tmdb(1), &not_found)
            .await
            .expect("record");
        raw_exec(&path, "UPDATE movies SET in_library = 1").await;
        let claimed = claim_movie(&store, 1, 'a', 30).await;
        assert_eq!(
            (claimed, movie_searches_sorted(&store).await),
            (false, vec![(1, not_found)])
        );
    }

    #[tokio::test]
    async fn released_movie_claim_is_failed_and_claimable_again() {
        let (_dir, _path, store) = store_with_movies(&[1]).await;
        assert!(claim_movie(&store, 1, 'a', 5).await);
        store
            .release_movie_download(tmdb(1), &infohash('a'), 8)
            .await
            .expect("release");
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(1, at(8, SearchOutcome::Failed))]
        );
        assert!(claim_movie(&store, 1, 'b', 11).await);
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(1, at(11, SearchOutcome::Sent(infohash('b'))))]
        );
    }

    #[tokio::test]
    async fn release_with_another_hash_leaves_the_claim() {
        let (_dir, _path, store) = store_with_movies(&[1]).await;
        assert!(claim_movie(&store, 1, 'a', 5).await);
        store
            .release_movie_download(tmdb(1), &infohash('b'), 8)
            .await
            .expect("release");
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(1, at(5, SearchOutcome::Sent(infohash('a'))))]
        );
    }

    #[tokio::test]
    async fn movie_download_state_touches_only_its_movie() {
        let (_dir, _path, store) = store_with_movies(&[1, 2, 3]).await;
        assert!(claim_movie(&store, 3, 'a', 1).await);
        store
            .record_movie_search(tmdb(1), &at(2, SearchOutcome::NotFound))
            .await
            .expect("record");
        assert!(claim_movie(&store, 1, 'a', 3).await);
        store
            .release_movie_download(tmdb(1), &infohash('a'), 4)
            .await
            .expect("release");
        assert_eq!(
            movie_searches_sorted(&store).await,
            [
                (1, at(4, SearchOutcome::Failed)),
                (3, at(1, SearchOutcome::Sent(infohash('a')))),
            ]
        );
    }

    #[tokio::test]
    async fn refresh_keeps_movie_download_state() {
        let (_dir, _path, store) = store_with_movies(&[1]).await;
        assert!(claim_movie(&store, 1, 'a', 5).await);
        let newer = movie(1, "Newer", [Some("2024-01-01"), Some("2024-02-01"), None]);
        assert!(store.update_movie(&newer).await.expect("update"));
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(1, at(5, SearchOutcome::Sent(infohash('a'))))]
        );
        assert_eq!(store.list_movies().await.expect("list"), [newer]);
    }

    #[tokio::test]
    async fn corrupt_movie_search_rows_are_store_errors() {
        let (_dir, path, store) = store_with_movies(&[1]).await;
        raw_exec(
            &path,
            "UPDATE movies SET searched_at = 5, torrent_hash = 'zz' WHERE tmdb_id = 1",
        )
        .await;
        assert!(matches!(
            store.movie_searches().await,
            Err(CoreError::Store)
        ));
        raw_exec(
            &path,
            &format!(
                "UPDATE movies SET torrent_hash = '{}', search_failed = 1 WHERE tmdb_id = 1",
                "a".repeat(40)
            ),
        )
        .await;
        assert!(matches!(
            store.movie_searches().await,
            Err(CoreError::Store)
        ));
        raw_exec(
            &path,
            "INSERT INTO movies (tmdb_id, title, in_library) VALUES (0, 'Zero', 1)",
        )
        .await;
        assert!(matches!(
            store.library_movies().await,
            Err(CoreError::Store)
        ));
    }

    fn sent_movie(at_seconds: i64, hash: char, error: Option<&str>) -> LastSearch {
        LastSearch {
            import_error: error.map(str::to_owned),
            ..at(at_seconds, SearchOutcome::Sent(infohash(hash)))
        }
    }

    async fn mark_movie(store: &Sqlite, id: u32, hash: char) -> bool {
        store
            .mark_movie_imported(tmdb(id), &infohash(hash))
            .await
            .expect("mark")
    }

    async fn fail_movie_import(store: &Sqlite, id: u32, hash: char, error: &str) {
        store
            .record_movie_import_failure(tmdb(id), &infohash(hash), error)
            .await
            .expect("record");
    }

    async fn library_ids(store: &Sqlite) -> Vec<u32> {
        let mut ids: Vec<_> = store
            .library_movies()
            .await
            .expect("library")
            .into_iter()
            .map(TmdbId::get)
            .collect();
        ids.sort_unstable();
        ids
    }

    #[tokio::test]
    async fn movie_imports_migration_keeps_existing_movies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0010").await;
        raw_exec(
            &path,
            &format!(
                "INSERT INTO movies (tmdb_id, title, searched_at, torrent_hash) \
                 VALUES (11, 'Old', 5, '{}')",
                "a".repeat(40)
            ),
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");
        assert_eq!(
            store.list_movies().await.expect("list"),
            [movie(11, "Old", [None, None, None])]
        );
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(11, sent_movie(5, 'a', None))]
        );
        assert_eq!(library_ids(&store).await, Vec::<u32>::new());
        let outside = count(&path, "SELECT COUNT(*) FROM movies WHERE in_library = 0").await;
        assert_eq!(outside, 1);
    }

    #[tokio::test]
    async fn imported_movie_is_in_the_library_and_its_error_cleared() {
        let (_dir, _path, store) = store_with_movies(&[11, 12]).await;
        assert!(claim_movie(&store, 11, 'a', 5).await);
        assert!(claim_movie(&store, 12, 'b', 6).await);
        fail_movie_import(&store, 11, 'a', "disk full").await;
        fail_movie_import(&store, 12, 'b', "disk full").await;
        assert_eq!(
            movie_searches_sorted(&store).await,
            [
                (11, sent_movie(5, 'a', Some("disk full"))),
                (12, sent_movie(6, 'b', Some("disk full"))),
            ]
        );

        assert!(mark_movie(&store, 11, 'a').await);
        assert_eq!(library_ids(&store).await, [11]);
        assert_eq!(
            movie_searches_sorted(&store).await,
            [
                (11, sent_movie(5, 'a', None)),
                (12, sent_movie(6, 'b', Some("disk full"))),
            ]
        );
    }

    #[tokio::test]
    async fn movie_import_under_another_hash_or_of_an_imported_movie_changes_nothing() {
        let (_dir, _path, store) = store_with_movies(&[11, 12]).await;
        assert!(claim_movie(&store, 11, 'a', 5).await);
        assert!(!mark_movie(&store, 11, 'b').await);
        assert!(!mark_movie(&store, 12, 'a').await);
        assert_eq!(library_ids(&store).await, Vec::<u32>::new());
        assert!(mark_movie(&store, 11, 'a').await);
        assert!(!mark_movie(&store, 11, 'a').await);
    }

    #[tokio::test]
    async fn movie_import_failure_under_another_hash_or_in_the_library_is_ignored() {
        let (_dir, _path, store) = store_with_movies(&[11]).await;
        assert!(claim_movie(&store, 11, 'a', 5).await);
        fail_movie_import(&store, 11, 'b', "x").await;
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(11, sent_movie(5, 'a', None))]
        );
        assert!(mark_movie(&store, 11, 'a').await);
        fail_movie_import(&store, 11, 'a', "late").await;
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(11, sent_movie(5, 'a', None))]
        );
    }

    #[tokio::test]
    async fn release_leaves_an_imported_movie_alone() {
        let (_dir, _path, store) = store_with_movies(&[11]).await;
        assert!(claim_movie(&store, 11, 'a', 5).await);
        assert!(mark_movie(&store, 11, 'a').await);
        store
            .release_movie_download(tmdb(11), &infohash('a'), 99)
            .await
            .expect("release");
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(11, sent_movie(5, 'a', None))]
        );
        assert_eq!(library_ids(&store).await, [11]);
    }

    #[tokio::test]
    async fn release_and_new_movie_claim_start_without_the_old_error() {
        let (_dir, path, store) = store_with_movies(&[11, 12]).await;
        assert!(claim_movie(&store, 11, 'a', 5).await);
        fail_movie_import(&store, 11, 'a', "disk full").await;
        store
            .release_movie_download(tmdb(11), &infohash('a'), 9)
            .await
            .expect("release");
        raw_exec(
            &path,
            "UPDATE movies SET import_error = 'stale' WHERE tmdb_id = 12",
        )
        .await;
        assert!(claim_movie(&store, 12, 'b', 7).await);
        assert_eq!(
            movie_searches_sorted(&store).await,
            [
                (11, at(9, SearchOutcome::Failed)),
                (12, sent_movie(7, 'b', None)),
            ]
        );
    }

    async fn subscribe_person(store: &Sqlite, id: u32, movies: &[Movie]) -> bool {
        store
            .insert_person(
                tmdb(id),
                &format!("Person {id}"),
                Some(&format!("https://p/{id}.jpg")),
                movies,
            )
            .await
            .expect("insert person")
    }

    async fn direct_flags(path: &Path) -> Vec<(i64, i64)> {
        sqlx::query_as("SELECT tmdb_id, direct FROM movies ORDER BY tmdb_id")
            .fetch_all(&mut raw(path).await)
            .await
            .expect("direct flags")
    }

    async fn person_movies(path: &Path) -> Vec<(i64, i64)> {
        sqlx::query_as("SELECT person_id, movie_id FROM person_movies ORDER BY person_id, movie_id")
            .fetch_all(&mut raw(path).await)
            .await
            .expect("person movies")
    }

    #[tokio::test]
    async fn subscribing_to_a_person_stores_each_credit_movie_once_not_direct() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        let credits = [
            movie(12, "B", [None, None, None]),
            movie(11, "A", [None, None, None]),
        ];
        assert!(subscribe_person(&store, 1, &credits).await);
        assert_eq!(movie_ids(&store).await, [11, 12]);
        assert_eq!(direct_flags(&path).await, [(11, 0), (12, 0)]);
        assert_eq!(person_movies(&path).await, [(1, 11), (1, 12)]);
        let people: Vec<(i64, String, Option<String>)> =
            sqlx::query_as("SELECT tmdb_id, name, profile_url FROM people")
                .fetch_all(&mut raw(&path).await)
                .await
                .expect("people");
        assert_eq!(
            people,
            [(1, "Person 1".into(), Some("https://p/1.jpg".into()))]
        );
    }

    #[tokio::test]
    async fn a_movie_two_people_cover_is_stored_once() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        let [m11, m12, m13] = [11, 12, 13].map(|id| movie(id, "M", [None, None, None]));
        assert!(subscribe_person(&store, 1, &[m11, m12.clone()]).await);
        assert!(subscribe_person(&store, 2, &[m12, m13]).await);
        assert_eq!(movie_ids(&store).await, [11, 12, 13]);
        assert_eq!(
            person_movies(&path).await,
            [(1, 11), (1, 12), (2, 12), (2, 13)]
        );
    }

    #[tokio::test]
    async fn subscribing_to_a_stored_person_changes_nothing() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        assert!(subscribe_person(&store, 1, &[movie(11, "M", [None, None, None])]).await);
        let renamed = store
            .insert_person(
                tmdb(1),
                "Other",
                Some("https://p/other.jpg"),
                &[movie(14, "M", [None, None, None])],
            )
            .await
            .expect("again");
        assert!(!renamed);
        assert_eq!(movie_ids(&store).await, [11]);
        assert_eq!(person_movies(&path).await, [(1, 11)]);
        let stored: (String, Option<String>) =
            sqlx::query_as("SELECT name, profile_url FROM people WHERE tmdb_id = 1")
                .fetch_one(&mut raw(&path).await)
                .await
                .expect("person");
        assert_eq!(
            stored,
            ("Person 1".to_owned(), Some("https://p/1.jpg".to_owned()))
        );
    }

    #[tokio::test]
    async fn person_coverage_keeps_a_stored_movies_data_and_state() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        let old = movie(11, "Old", [None, None, None]);
        assert!(store.insert_movie(&old).await.expect("insert"));
        assert!(claim_movie(&store, 11, 'a', 5).await);
        let new = movie(11, "New", [None, None, None]);
        assert!(subscribe_person(&store, 1, &[new]).await);
        assert_eq!(store.list_movies().await.expect("list"), [old]);
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(11, sent_movie(5, 'a', None))]
        );
        assert_eq!(direct_flags(&path).await, [(11, 1)]);
        assert_eq!(person_movies(&path).await, [(1, 11)]);
    }

    #[tokio::test]
    async fn subscribing_directly_to_a_person_covered_movie_makes_it_direct() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        let covered = movie(11, "M", [None, None, None]);
        assert!(subscribe_person(&store, 1, std::slice::from_ref(&covered)).await);
        assert!(store.insert_movie(&covered).await.expect("direct"));
        assert_eq!(direct_flags(&path).await, [(11, 1)]);
        assert!(!store.insert_movie(&covered).await.expect("again"));
        let uncovered = movie(12, "M", [None, None, None]);
        assert!(store.insert_movie(&uncovered).await.expect("decoy"));
        assert_eq!(direct_flags(&path).await, [(11, 1), (12, 1)]);
        assert_eq!(person_movies(&path).await, [(1, 11)]);
    }

    #[tokio::test]
    async fn a_failed_person_insert_stores_nothing() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        raw_exec(
            &path,
            "CREATE TRIGGER fail_12 BEFORE INSERT ON person_movies WHEN NEW.movie_id = 12 \
             BEGIN SELECT RAISE(ABORT, 'test'); END",
        )
        .await;
        let credits = [
            movie(11, "A", [None, None, None]),
            movie(12, "B", [None, None, None]),
        ];
        let result = store
            .insert_person(tmdb(1), "Person 1", None, &credits)
            .await;
        assert!(matches!(result, Err(CoreError::Store)));
        for sql in [
            "SELECT COUNT(*) FROM people",
            "SELECT COUNT(*) FROM movies",
            "SELECT COUNT(*) FROM person_movies",
        ] {
            assert_eq!(count(&path, sql).await, 0, "{sql}");
        }
    }

    async fn people_of(store: &Sqlite) -> Vec<(u32, Vec<u32>)> {
        store
            .people()
            .await
            .expect("people")
            .into_iter()
            .map(|(id, movies)| (id.get(), movies.iter().map(|m| m.get()).collect()))
            .collect()
    }

    #[tokio::test]
    async fn people_lists_each_person_with_the_movies_they_cover_ascending() {
        let (_dir, _path, store) = store_with_movies(&[]).await;
        let m = |id| movie(id, "M", [None, None, None]);
        assert!(subscribe_person(&store, 2, &[m(13), m(11)]).await);
        assert!(subscribe_person(&store, 1, &[m(12)]).await);
        assert!(subscribe_person(&store, 3, &[]).await);
        assert_eq!(
            people_of(&store).await,
            [(1, vec![12]), (2, vec![11, 13]), (3, vec![])]
        );
    }

    #[tokio::test]
    async fn covering_adds_new_movies_without_a_direct_subscription() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        assert!(subscribe_person(&store, 1, &[movie(11, "A", [None, None, None])]).await);
        let added = [movie(12, "B", [None, None, None])];
        assert!(store.cover_movies(tmdb(1), &added).await.expect("cover"));
        assert_eq!(movie_ids(&store).await, [11, 12]);
        assert_eq!(direct_flags(&path).await, [(11, 0), (12, 0)]);
        assert_eq!(person_movies(&path).await, [(1, 11), (1, 12)]);
    }

    #[tokio::test]
    async fn covering_keeps_a_stored_movies_data_and_state_and_a_covered_movie_as_it_was() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        assert!(
            store
                .insert_movie(&movie(11, "Old", [None, None, None]))
                .await
                .expect("insert")
        );
        assert!(claim_movie(&store, 11, 'a', 5).await);
        assert!(subscribe_person(&store, 1, &[movie(12, "Twelve", [None, None, None])]).await);
        let again = [
            movie(11, "New", [None, None, None]),
            movie(12, "New", [None, None, None]),
        ];
        assert!(store.cover_movies(tmdb(1), &again).await.expect("cover"));
        let titles: Vec<_> = store
            .list_movies()
            .await
            .expect("list")
            .into_iter()
            .map(|m| (m.summary.id.get(), m.summary.title))
            .collect();
        assert_eq!(titles, [(11, "Old".to_owned()), (12, "Twelve".to_owned())]);
        assert_eq!(direct_flags(&path).await, [(11, 1), (12, 0)]);
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(11, at(5, SearchOutcome::Sent(infohash('a'))))]
        );
        assert_eq!(person_movies(&path).await, [(1, 11), (1, 12)]);
    }

    #[tokio::test]
    async fn covering_for_an_unstored_person_stores_nothing() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        let added = [movie(11, "A", [None, None, None])];
        assert!(!store.cover_movies(tmdb(9), &added).await.expect("cover"));
        assert!(!store.cover_movies(tmdb(9), &[]).await.expect("cover"));
        for sql in [
            "SELECT COUNT(*) FROM movies",
            "SELECT COUNT(*) FROM person_movies",
        ] {
            assert_eq!(count(&path, sql).await, 0, "{sql}");
        }
    }

    #[tokio::test]
    async fn a_failed_cover_stores_nothing() {
        let cases = [
            (
                "person_movies",
                "CREATE TRIGGER fail_12 BEFORE INSERT ON person_movies WHEN NEW.movie_id = 12 \
                 BEGIN SELECT RAISE(ABORT, 'test'); END",
            ),
            (
                "movies",
                "CREATE TRIGGER fail_12 BEFORE INSERT ON movies WHEN NEW.tmdb_id = 12 \
                 BEGIN SELECT RAISE(ABORT, 'test'); END",
            ),
        ];
        for (case, trigger) in cases {
            let (_dir, path, store) = store_with_movies(&[]).await;
            assert!(subscribe_person(&store, 1, &[]).await);
            raw_exec(&path, trigger).await;
            let credits = [
                movie(11, "A", [None, None, None]),
                movie(12, "B", [None, None, None]),
            ];
            let result = store.cover_movies(tmdb(1), &credits).await;
            assert!(matches!(result, Err(CoreError::Store)), "{case}");
            for sql in [
                "SELECT COUNT(*) FROM movies",
                "SELECT COUNT(*) FROM person_movies",
            ] {
                assert_eq!(count(&path, sql).await, 0, "{case}: {sql}");
            }
        }
    }

    #[tokio::test]
    async fn people_with_an_unreadable_id_is_a_store_error() {
        let cases = [
            (
                "person",
                "INSERT INTO people (tmdb_id, name) VALUES (0, 'Zero')",
            ),
            (
                "movie",
                "INSERT INTO people (tmdb_id, name) VALUES (1, 'One'); \
                 INSERT INTO movies (tmdb_id, title) VALUES (0, 'Zero'); \
                 INSERT INTO person_movies (person_id, movie_id) VALUES (1, 0)",
            ),
        ];
        for (case, sql) in cases {
            let (_dir, path, store) = store_with_movies(&[]).await;
            raw_exec(&path, sql).await;
            assert!(
                matches!(store.people().await, Err(CoreError::Store)),
                "{case}"
            );
        }
    }

    #[tokio::test]
    async fn removing_a_person_removes_only_the_movies_nobody_else_wants() {
        let (_dir, path, store) = store_with_movies(&[10]).await;
        let m = |id| movie(id, "M", [None, None, None]);
        assert!(subscribe_person(&store, 1, &[m(10), m(11), m(12), m(13), m(14)]).await);
        assert!(subscribe_person(&store, 2, &[m(12)]).await);
        assert!(claim_movie(&store, 13, 'a', 5).await);
        raw_exec(
            &path,
            "UPDATE movies SET in_library = 1 WHERE tmdb_id = 14; \
             INSERT INTO movies (tmdb_id, title, direct) VALUES (20, 'M', 0)",
        )
        .await;
        assert!(store.delete_person(tmdb(1)).await.expect("delete"));
        assert_eq!(movie_ids(&store).await, [10, 12, 13, 14]);
        assert_eq!(person_movies(&path).await, [(2, 12)]);
        assert_eq!(count(&path, "SELECT COUNT(*) FROM people").await, 1);
        assert_eq!(direct_flags(&path).await[0], (10, 1));
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(13, sent_movie(5, 'a', None))]
        );
    }

    #[tokio::test]
    async fn removing_an_unstored_person_changes_nothing() {
        let (_dir, path, store) = store_with_movies(&[]).await;
        assert!(subscribe_person(&store, 1, &[movie(11, "M", [None, None, None])]).await);
        raw_exec(
            &path,
            "INSERT INTO movies (tmdb_id, title, direct) VALUES (20, 'Orphan', 0)",
        )
        .await;
        assert!(!store.delete_person(tmdb(9)).await.expect("delete"));
        assert_eq!(movie_ids(&store).await, [11, 20]);
        assert_eq!(person_movies(&path).await, [(1, 11)]);
    }

    #[tokio::test]
    async fn a_failed_person_removal_changes_nothing() {
        let cases = [
            (
                "people",
                "CREATE TRIGGER refuse BEFORE DELETE ON people \
                 BEGIN SELECT RAISE(ABORT, 'test'); END",
            ),
            (
                "movies",
                "CREATE TRIGGER refuse BEFORE DELETE ON movies WHEN OLD.tmdb_id = 12 \
                 BEGIN SELECT RAISE(ABORT, 'test'); END",
            ),
        ];
        for (case, trigger) in cases {
            let (_dir, path, store) = store_with_movies(&[]).await;
            let m = |id| movie(id, "M", [None, None, None]);
            assert!(subscribe_person(&store, 1, &[m(11), m(12)]).await);
            raw_exec(&path, trigger).await;
            let result = store.delete_person(tmdb(1)).await;
            assert!(matches!(result, Err(CoreError::Store)), "{case}");
            assert_eq!(
                count(&path, "SELECT COUNT(*) FROM people").await,
                1,
                "{case}"
            );
            assert_eq!(person_movies(&path).await, [(1, 11), (1, 12)], "{case}");
            assert_eq!(movie_ids(&store).await, [11, 12], "{case}");
        }
    }

    #[tokio::test]
    async fn subscribed_people_are_listed_by_name_then_id() {
        let (_dir, _path, store) = store_with_movies(&[]).await;
        for (id, name) in [(3, "Ann"), (1, "Bob"), (2, "Ann")] {
            assert!(
                store
                    .insert_person(tmdb(id), name, None, &[])
                    .await
                    .expect("insert")
            );
        }
        let listed: Vec<_> = store
            .subscribed_people()
            .await
            .expect("list")
            .into_iter()
            .map(|(id, name)| (id.get(), name))
            .collect();
        assert_eq!(
            listed,
            [
                (2, "Ann".to_owned()),
                (3, "Ann".to_owned()),
                (1, "Bob".to_owned())
            ]
        );
    }

    #[tokio::test]
    async fn listing_an_unreadable_person_is_a_store_error() {
        let cases = [
            (
                "id",
                "INSERT INTO people (tmdb_id, name) VALUES (0, 'Zero')",
            ),
            ("table", "DROP TABLE person_movies; DROP TABLE people"),
        ];
        for (case, sql) in cases {
            let (_dir, path, store) = store_with_movies(&[]).await;
            raw_exec(&path, sql).await;
            assert!(
                matches!(store.subscribed_people().await, Err(CoreError::Store)),
                "{case}"
            );
        }
    }

    #[tokio::test]
    async fn a_released_claim_on_a_movie_nobody_wants_removes_it() {
        let (_dir, _path, store) = store_with_movies(&[10]).await;
        let m = |id| movie(id, "M", [None, None, None]);
        assert!(subscribe_person(&store, 1, &[m(10), m(11), m(12), m(13)]).await);
        assert!(subscribe_person(&store, 2, &[m(12)]).await);
        for (id, hash) in [(10, 'a'), (11, 'b'), (12, 'c'), (13, 'd')] {
            assert!(claim_movie(&store, id, hash, 5).await);
        }
        assert!(store.delete_person(tmdb(1)).await.expect("delete"));
        for (id, hash) in [(10, 'a'), (11, 'b'), (12, 'c'), (13, 'e')] {
            store
                .release_movie_download(tmdb(id), &infohash(hash), 6)
                .await
                .expect("release");
        }
        assert_eq!(movie_ids(&store).await, [10, 12, 13]);
        assert_eq!(
            movie_searches_sorted(&store).await,
            [
                (10, at(6, SearchOutcome::Failed)),
                (12, at(6, SearchOutcome::Failed)),
                (13, sent_movie(5, 'd', None)),
            ]
        );
    }

    #[tokio::test]
    async fn a_failed_release_changes_nothing() {
        let cases = [
            (
                "delete",
                "CREATE TRIGGER refuse BEFORE DELETE ON movies \
                 BEGIN SELECT RAISE(ABORT, 'test'); END",
            ),
            (
                "update",
                "CREATE TRIGGER refuse BEFORE UPDATE ON movies \
                 BEGIN SELECT RAISE(ABORT, 'test'); END",
            ),
        ];
        for (case, trigger) in cases {
            let (_dir, path, store) = store_with_movies(&[]).await;
            assert!(subscribe_person(&store, 1, &[movie(11, "M", [None, None, None])]).await);
            assert!(claim_movie(&store, 11, 'b', 5).await);
            assert!(store.delete_person(tmdb(1)).await.expect("delete"));
            raw_exec(&path, trigger).await;
            let result = store
                .release_movie_download(tmdb(11), &infohash('b'), 6)
                .await;
            assert!(matches!(result, Err(CoreError::Store)), "{case}");
            assert_eq!(movie_ids(&store).await, [11], "{case}");
            assert_eq!(
                movie_searches_sorted(&store).await,
                [(11, sent_movie(5, 'b', None))],
                "{case}"
            );
        }
    }

    #[tokio::test]
    async fn people_migration_keeps_existing_movies_direct() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0011").await;
        raw_exec(
            &path,
            &format!(
                "INSERT INTO movies (tmdb_id, title, searched_at, torrent_hash) \
                 VALUES (11, 'Old', 5, '{}'); \
                 INSERT INTO movies (tmdb_id, title) VALUES (12, 'Other')",
                "a".repeat(40)
            ),
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");
        assert_eq!(direct_flags(&path).await, [(11, 1), (12, 1)]);
        assert_eq!(
            store.list_movies().await.expect("list"),
            [
                movie(11, "Old", [None, None, None]),
                movie(12, "Other", [None, None, None]),
            ]
        );
        assert_eq!(
            movie_searches_sorted(&store).await,
            [(11, sent_movie(5, 'a', None))]
        );
        let again = store
            .insert_movie(&movie(11, "Old", [None, None, None]))
            .await
            .expect("insert");
        assert!(!again);
    }

    async fn movie_marks(store: &Sqlite, user: UserId) -> Vec<u32> {
        let mut ids: Vec<u32> = store
            .watched_movies(user)
            .await
            .expect("watched movies")
            .into_iter()
            .map(TmdbId::get)
            .collect();
        ids.sort_unstable();
        ids
    }

    async fn watch_movie(store: &Sqlite, user: UserId, id: u32) {
        store
            .mark_movie_watched(user, tmdb(id))
            .await
            .expect("mark movie");
    }

    #[tokio::test]
    async fn movie_watched_marks_are_per_user() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        watch_movie(&store, alice, 11).await;
        watch_movie(&store, alice, 12).await;
        watch_movie(&store, bob, 11).await;
        mark(&store, alice, 11, &[key(1, 1)]).await;
        mark(&store, alice, 13, &[key(1, 1)]).await;
        assert_eq!(movie_marks(&store, alice).await, [11, 12]);
        assert_eq!(movie_marks(&store, bob).await, [11]);
    }

    #[tokio::test]
    async fn marking_a_movie_twice_keeps_one_mark() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        watch_movie(&store, alice, 11).await;
        watch_movie(&store, alice, 11).await;
        let path = dir.path().join("db.sqlite");
        assert_eq!(count(&path, "SELECT COUNT(*) FROM movie_watched").await, 1);
    }

    #[tokio::test]
    async fn unmarking_a_movie_removes_only_that_mark() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        watch_movie(&store, alice, 11).await;
        watch_movie(&store, alice, 12).await;
        watch_movie(&store, bob, 11).await;
        for _ in 0..2 {
            store
                .unmark_movie_watched(alice, tmdb(11))
                .await
                .expect("unmark movie");
            assert_eq!(movie_marks(&store, alice).await, [12]);
            assert_eq!(movie_marks(&store, bob).await, [11]);
        }
    }

    #[tokio::test]
    async fn removing_a_user_removes_their_movie_marks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        watch_movie(&store, alice, 11).await;
        watch_movie(&store, bob, 11).await;
        assert!(store.delete_user(alice).await.expect("delete"));
        let path = dir.path().join("db.sqlite");
        assert_eq!(count(&path, "SELECT COUNT(*) FROM movie_watched").await, 1);
        assert_eq!(movie_marks(&store, bob).await, [11]);
    }

    #[tokio::test]
    async fn removing_a_movie_keeps_its_watched_marks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        subscribe_person(&store, 1, &[movie(11, "M", [None; 3])]).await;
        watch_movie(&store, alice, 11).await;
        assert!(store.delete_person(tmdb(1)).await.expect("delete person"));
        assert_eq!(movie_ids(&store).await, Vec::<u32>::new());
        assert_eq!(movie_marks(&store, alice).await, [11]);
    }

    #[tokio::test]
    async fn a_movie_mark_needs_an_existing_user() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let result = store.mark_movie_watched(UserId::new(99), tmdb(11)).await;
        assert!(matches!(result, Err(CoreError::Store)));
        let path = dir.path().join("db.sqlite");
        assert_eq!(count(&path, "SELECT COUNT(*) FROM movie_watched").await, 0);
    }

    #[tokio::test]
    async fn an_unreadable_movie_mark_is_a_store_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        let bob = add(&store, "bob").await;
        let sql = format!(
            "INSERT INTO movie_watched VALUES ({}, 0), ({}, 4294967307)",
            alice.get(),
            bob.get()
        );
        raw_exec(&dir.path().join("db.sqlite"), &sql).await;
        for (case, user) in [("zero", alice), ("beyond u32", bob)] {
            let read = store.watched_movies(user).await;
            assert!(matches!(read, Err(CoreError::Store)), "{case}");
        }
    }

    #[tokio::test]
    async fn movie_mark_writes_and_reads_fail_without_their_table() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let alice = add(&store, "alice").await;
        raw_exec(&dir.path().join("db.sqlite"), "DROP TABLE movie_watched").await;
        let read = store.watched_movies(alice).await.map(|_| ());
        let marked = store.mark_movie_watched(alice, tmdb(11)).await;
        let unmark = store.unmark_movie_watched(alice, tmdb(11)).await;
        for (case, result) in [("read", read), ("mark", marked), ("unmark", unmark)] {
            assert!(matches!(result, Err(CoreError::Store)), "{case}");
        }
    }

    fn mbid(n: u8) -> MusicBrainzId {
        MusicBrainzId::parse(&format!("00000000-0000-4000-8000-{n:012}")).expect("mbid")
    }

    fn album(n: u8, title: &str, year: Option<u16>) -> Album {
        Album {
            id: mbid(n),
            title: title.into(),
            year,
        }
    }

    fn artist(n: u8, name: &str, albums: Vec<Album>) -> Artist {
        Artist {
            summary: ArtistSummary {
                id: mbid(n),
                name: name.into(),
                kind: None,
                country: None,
                disambiguation: None,
            },
            albums,
        }
    }

    async fn artist_rows(path: &Path) -> Vec<ArtistRow> {
        sqlx::query_as(
            "SELECT mbid, name, kind, country, disambiguation FROM artists ORDER BY mbid",
        )
        .fetch_all(&mut raw(path).await)
        .await
        .expect("artist rows")
    }

    async fn album_rows(path: &Path) -> Vec<(String, String, Option<i64>, i64)> {
        sqlx::query_as("SELECT mbid, title, year, in_library FROM albums ORDER BY mbid")
            .fetch_all(&mut raw(path).await)
            .await
            .expect("album rows")
    }

    async fn artist_album_links(path: &Path) -> Vec<(String, String)> {
        sqlx::query_as("SELECT artist_id, album_id FROM artist_albums ORDER BY artist_id, album_id")
            .fetch_all(&mut raw(path).await)
            .await
            .expect("artist album links")
    }

    fn sid(n: u8) -> String {
        mbid(n).as_str().to_owned()
    }

    fn arow(
        n: u8,
        title: &str,
        year: Option<i64>,
        in_library: i64,
    ) -> (String, String, Option<i64>, i64) {
        (sid(n), title.to_owned(), year, in_library)
    }

    fn link(artist: u8, album: u8) -> (String, String) {
        (sid(artist), sid(album))
    }

    #[tokio::test]
    async fn subscribing_stores_the_artist_and_its_albums_as_wanted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let mut full = artist(
            1,
            "Radiohead",
            vec![
                album(10, "Ten", Some(1993)),
                album(11, "Eleven", None),
                album(12, "Twelve", Some(2099)),
            ],
        );
        full.summary.kind = Some("Group".into());
        full.summary.country = CountryCode::parse("GB");
        full.summary.disambiguation = Some("UK rock band".into());

        assert!(store.insert_artist(&full).await.expect("insert"));

        assert_eq!(
            artist_rows(&path).await,
            [(
                sid(1),
                "Radiohead".to_owned(),
                Some("Group".to_owned()),
                Some("gb".to_owned()),
                Some("UK rock band".to_owned()),
            )]
        );
        assert_eq!(
            album_rows(&path).await,
            [
                arow(10, "Ten", Some(1993), 0),
                arow(11, "Eleven", None, 0),
                arow(12, "Twelve", Some(2099), 0),
            ]
        );
        assert_eq!(
            artist_album_links(&path).await,
            [link(1, 10), link(1, 11), link(1, 12)]
        );
    }

    #[tokio::test]
    async fn resubscribing_returns_false_and_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let first = artist(1, "First", vec![album(10, "Ten", Some(1993))]);
        assert!(store.insert_artist(&first).await.expect("insert"));

        let again = artist(
            1,
            "Renamed",
            vec![
                album(10, "Renamed", Some(2000)),
                album(13, "Thirteen", None),
            ],
        );
        assert!(!store.insert_artist(&again).await.expect("again"));

        let named = |n: u8, name: &str| (sid(n), name.to_owned(), None, None, None);
        assert_eq!(artist_rows(&path).await, [named(1, "First")]);
        assert_eq!(album_rows(&path).await, [arow(10, "Ten", Some(1993), 0)]);
        assert_eq!(artist_album_links(&path).await, [link(1, 10)]);

        let other = artist(2, "Other", vec![album(13, "Thirteen", None)]);
        assert!(store.insert_artist(&other).await.expect("other"));
        assert_eq!(
            artist_rows(&path).await,
            [named(1, "First"), named(2, "Other")]
        );
        assert_eq!(
            album_rows(&path).await,
            [
                arow(10, "Ten", Some(1993), 0),
                arow(13, "Thirteen", None, 0)
            ]
        );
        assert_eq!(artist_album_links(&path).await, [link(1, 10), link(2, 13)]);
    }

    #[tokio::test]
    async fn an_album_shared_by_two_artists_is_stored_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let first = artist(
            1,
            "One",
            vec![album(10, "Ten", Some(1993)), album(11, "Eleven", None)],
        );
        assert!(store.insert_artist(&first).await.expect("first"));
        raw_exec(
            &path,
            &format!(
                "UPDATE albums SET in_library = 1 WHERE mbid = '{}'",
                sid(10)
            ),
        )
        .await;

        let second = artist(2, "Two", vec![album(10, "Ten again", Some(2001))]);
        assert!(store.insert_artist(&second).await.expect("second"));

        assert_eq!(
            album_rows(&path).await,
            [
                arow(10, "Ten again", Some(2001), 1),
                arow(11, "Eleven", None, 0)
            ]
        );
        assert_eq!(
            artist_album_links(&path).await,
            [link(1, 10), link(1, 11), link(2, 10)]
        );
    }

    #[tokio::test]
    async fn a_repeated_album_in_one_write_is_stored_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let repeated = artist(
            1,
            "One",
            vec![
                album(10, "First", Some(1990)),
                album(11, "Eleven", None),
                album(10, "Last", Some(1991)),
            ],
        );
        assert!(store.insert_artist(&repeated).await.expect("insert"));
        assert_eq!(
            album_rows(&path).await,
            [arow(10, "Last", Some(1991), 0), arow(11, "Eleven", None, 0)]
        );
        assert_eq!(artist_album_links(&path).await, [link(1, 10), link(1, 11)]);

        let twice = [album(12, "A", None), album(12, "B", None)];
        assert!(store.cover_albums(&mbid(1), &twice).await.expect("cover"));
        assert_eq!(
            album_rows(&path).await,
            [
                arow(10, "Last", Some(1991), 0),
                arow(11, "Eleven", None, 0),
                arow(12, "B", None, 0),
            ]
        );
        assert_eq!(
            artist_album_links(&path).await,
            [link(1, 10), link(1, 11), link(1, 12)]
        );
    }

    #[tokio::test]
    async fn covering_albums_adds_new_ones_and_follows_title_and_year() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let stored = artist(
            1,
            "One",
            vec![album(10, "Ten", Some(1993)), album(11, "Eleven", None)],
        );
        assert!(store.insert_artist(&stored).await.expect("insert"));
        raw_exec(
            &path,
            &format!(
                "UPDATE albums SET in_library = 1 WHERE mbid = '{}'",
                sid(10)
            ),
        )
        .await;

        let covered = [
            album(10, "Ten (Remaster)", Some(1994)),
            album(12, "Twelve", None),
        ];
        assert!(store.cover_albums(&mbid(1), &covered).await.expect("cover"));

        assert_eq!(
            album_rows(&path).await,
            [
                arow(10, "Ten (Remaster)", Some(1994), 1),
                arow(11, "Eleven", None, 0),
                arow(12, "Twelve", None, 0),
            ]
        );
        assert_eq!(
            artist_album_links(&path).await,
            [link(1, 10), link(1, 11), link(1, 12)]
        );
    }

    #[tokio::test]
    async fn covering_albums_for_an_unstored_artist_writes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let other = artist(2, "Two", vec![album(20, "Twenty", None)]);
        assert!(store.insert_artist(&other).await.expect("insert"));

        let covered = store
            .cover_albums(&mbid(1), &[album(10, "Ten", None)])
            .await
            .expect("cover");

        assert!(!covered);
        assert_eq!(album_rows(&path).await, [arow(20, "Twenty", None, 0)]);
        assert_eq!(artist_album_links(&path).await, [link(2, 20)]);
    }

    #[tokio::test]
    async fn covering_albums_without_artist_tables_is_a_store_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let stored = artist(1, "One", vec![album(10, "Ten", None)]);
        assert!(store.insert_artist(&stored).await.expect("insert"));
        raw_exec(
            &dir.path().join("db.sqlite"),
            "DROP TABLE artist_albums; DROP TABLE albums; DROP TABLE artists",
        )
        .await;

        let covered = store
            .cover_albums(&mbid(1), &[album(11, "Eleven", None)])
            .await;

        assert!(matches!(covered, Err(CoreError::Store)));
    }

    #[tokio::test]
    async fn a_failed_artist_write_stores_nothing() {
        for (table, column, id) in [
            ("artists", "mbid", 1),
            ("albums", "mbid", 11),
            ("artist_albums", "album_id", 11),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = open_in(&dir).await;
            let path = dir.path().join("db.sqlite");
            raw_exec(
                &path,
                &format!(
                    "CREATE TRIGGER fail BEFORE INSERT ON {table} WHEN NEW.{column} = '{}' \
                     BEGIN SELECT RAISE(ABORT, 'no'); END",
                    sid(id)
                ),
            )
            .await;
            let all = artist(
                1,
                "One",
                vec![
                    album(10, "Ten", None),
                    album(11, "Eleven", None),
                    album(12, "Twelve", None),
                ],
            );

            let result = store.insert_artist(&all).await;

            assert!(matches!(result, Err(CoreError::Store)), "{table}");
            assert_eq!(artist_rows(&path).await, [], "{table}");
            assert_eq!(album_rows(&path).await, [], "{table}");
            assert_eq!(artist_album_links(&path).await, [], "{table}");
        }
    }

    #[tokio::test]
    async fn a_failed_artist_cover_stores_nothing() {
        for (table, column, failing) in [
            ("albums", "mbid", 12),
            ("albums", "mbid", 10),
            ("artist_albums", "album_id", 12),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = open_in(&dir).await;
            let path = dir.path().join("db.sqlite");
            let stored = artist(1, "One", vec![album(10, "Ten", Some(1993))]);
            assert!(store.insert_artist(&stored).await.expect("insert"));
            raw_exec(
                &path,
                &format!(
                    "CREATE TRIGGER fail BEFORE INSERT ON {table} WHEN NEW.{column} = '{}' \
                     BEGIN SELECT RAISE(ABORT, 'no'); END",
                    sid(failing)
                ),
            )
            .await;
            let covered = [
                album(10, "Renamed", Some(2000)),
                album(11, "Eleven", None),
                album(12, "Twelve", None),
            ];

            let result = store.cover_albums(&mbid(1), &covered).await;

            assert!(matches!(result, Err(CoreError::Store)), "{table} {failing}");
            assert_eq!(
                album_rows(&path).await,
                [arow(10, "Ten", Some(1993), 0)],
                "{table} {failing}"
            );
            assert_eq!(
                artist_album_links(&path).await,
                [link(1, 10)],
                "{table} {failing}"
            );
        }
    }

    #[tokio::test]
    async fn subscribed_artists_are_listed_by_name_then_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let mut beta = artist(1, "Beta", vec![]);
        beta.summary.kind = Some("Group".into());
        beta.summary.country = CountryCode::parse("GB");
        beta.summary.disambiguation = Some("UK band".into());
        let third = artist(3, "Beta", vec![]);
        let alpha = artist(2, "Alpha", vec![]);
        for stored in [&third, &beta, &alpha] {
            assert!(store.insert_artist(stored).await.expect("insert"));
        }

        let listed = store.artists().await.expect("artists");

        assert_eq!(listed, [alpha.summary, beta.summary, third.summary]);
    }

    #[tokio::test]
    async fn an_artists_albums_are_listed_by_year_then_title_with_their_library_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let one = artist(
            1,
            "One",
            vec![
                album(15, "A", Some(2001)),
                album(12, "Z", None),
                album(10, "B", Some(2001)),
                album(14, "A", None),
                album(13, "C", Some(1999)),
                album(11, "A", Some(2001)),
            ],
        );
        let two = artist(
            2,
            "Two",
            vec![album(20, "Twenty", Some(1990)), album(10, "B", Some(2001))],
        );
        assert!(store.insert_artist(&one).await.expect("one"));
        assert!(store.insert_artist(&two).await.expect("two"));
        raw_exec(
            &path,
            &format!(
                "UPDATE albums SET in_library = 1 WHERE mbid = '{}'",
                sid(10)
            ),
        )
        .await;

        let listed = store.albums(&mbid(1)).await.expect("albums");

        assert_eq!(
            listed,
            Some(vec![
                (album(13, "C", Some(1999)), wanted()),
                (album(11, "A", Some(2001)), wanted()),
                (album(15, "A", Some(2001)), wanted()),
                (
                    album(10, "B", Some(2001)),
                    AlbumState::InLibrary { needs_check: false }
                ),
                (album(14, "A", None), wanted()),
                (album(12, "Z", None), wanted()),
            ])
        );
    }

    fn wanted() -> AlbumState {
        AlbumState::Wanted { import_error: None }
    }

    #[tokio::test]
    async fn albums_carry_their_import_error_and_needs_check() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = open_in(&dir).await;
        let [a, b, c, d] = [10, 11, 12, 13].map(|n| album(n, "T", Some(2000 + u16::from(n))));
        let one = artist(1, "One", vec![a.clone(), b.clone(), c.clone(), d.clone()]);
        assert!(store.insert_artist(&one).await.expect("one"));
        for (n, set) in [
            (10, "in_library = 1, needs_check = 1"),
            (
                11,
                "in_library = 1, needs_check = 0, import_error = 'stale'",
            ),
            (12, "in_library = 0, import_error = 'disk full'"),
            (13, "in_library = 0, needs_check = 1, import_error = NULL"),
        ] {
            let sql = format!("UPDATE albums SET {set} WHERE mbid = '{}'", sid(n));
            raw_exec(&path, &sql).await;
        }

        let listed = store.albums(&mbid(1)).await.expect("albums");

        assert_eq!(
            listed,
            Some(vec![
                (a, AlbumState::InLibrary { needs_check: true }),
                (b, AlbumState::InLibrary { needs_check: false }),
                (
                    c,
                    AlbumState::Wanted {
                        import_error: Some("disk full".to_owned())
                    }
                ),
                (d, wanted()),
            ])
        );
    }

    #[tokio::test]
    async fn albums_of_an_unstored_artist_are_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let two = artist(2, "Two", vec![album(20, "Twenty", Some(1990))]);
        let three = artist(3, "Three", vec![]);
        assert!(store.insert_artist(&two).await.expect("two"));
        assert!(store.insert_artist(&three).await.expect("three"));

        assert_eq!(store.albums(&mbid(1)).await.expect("unstored"), None);
        assert_eq!(store.albums(&mbid(3)).await.expect("empty"), Some(vec![]));
    }

    #[tokio::test]
    async fn a_shared_wanted_album_is_listed_once_under_its_first_artist() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let ten = album(10, "Ten", Some(2000));
        let thirty_one = album(31, "ThirtyOne", Some(2000));
        for stored in [
            artist(2, "Alpha", vec![ten.clone()]),
            artist(1, "Beta", vec![ten.clone()]),
            artist(
                4,
                "Same",
                vec![album(30, "Thirty", Some(1990)), thirty_one.clone()],
            ),
            artist(
                3,
                "Same",
                vec![thirty_one.clone(), album(32, "ThirtyTwo", Some(2010))],
            ),
        ] {
            assert!(store.insert_artist(&stored).await.expect("insert"));
        }

        let listed = store.wanted_albums().await.expect("wanted");

        assert_eq!(
            listed,
            [
                (ten, "Alpha".to_owned()),
                (thirty_one, "Same".to_owned()),
                (album(32, "ThirtyTwo", Some(2010)), "Same".to_owned()),
                (album(30, "Thirty", Some(1990)), "Same".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn wanted_albums_are_ordered_by_artist_then_year_then_title() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let zed = artist(1, "Zed", vec![album(20, "Early", Some(1980))]);
        let abe = artist(
            2,
            "Abe",
            vec![
                album(15, "A", Some(2001)),
                album(12, "Z", None),
                album(11, "A", Some(2001)),
                album(13, "C", Some(1999)),
                album(14, "B", Some(2001)),
                album(16, "In", Some(1995)),
                album(17, "Undated", None),
            ],
        );
        assert!(store.insert_artist(&zed).await.expect("zed"));
        assert!(store.insert_artist(&abe).await.expect("abe"));
        raw_exec(
            &path,
            &format!(
                "UPDATE albums SET in_library = 1 WHERE mbid = '{}'; \
                 INSERT INTO albums (mbid, title, year) VALUES ('{}', 'Loose', 1970)",
                sid(16),
                sid(18)
            ),
        )
        .await;

        let listed = store.wanted_albums().await.expect("wanted");

        let by_abe = [
            album(13, "C", Some(1999)),
            album(11, "A", Some(2001)),
            album(15, "A", Some(2001)),
            album(14, "B", Some(2001)),
            album(17, "Undated", None),
            album(12, "Z", None),
        ]
        .map(|a| (a, "Abe".to_owned()));
        let mut expected = by_abe.to_vec();
        expected.push((album(20, "Early", Some(1980)), "Zed".to_owned()));
        assert_eq!(listed, expected);
    }

    #[tokio::test]
    async fn reading_an_unreadable_wanted_album_is_a_store_error() {
        let bad_album = format!(
            "INSERT INTO albums (mbid, title) VALUES ('not-an-id', 'X'); \
             INSERT INTO artist_albums VALUES ('{}', 'not-an-id')",
            sid(1)
        );
        for (case, sql) in [
            ("album id", bad_album.as_str()),
            ("year", "UPDATE albums SET year = 70000"),
            (
                "albums table",
                "DROP TABLE artist_albums; DROP TABLE albums",
            ),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = open_in(&dir).await;
            let stored = artist(1, "One", vec![album(10, "Ten", Some(1993))]);
            assert!(store.insert_artist(&stored).await.expect("insert"));
            raw_exec(&dir.path().join("db.sqlite"), sql).await;

            let read = store.wanted_albums().await;

            assert!(matches!(read, Err(CoreError::Store)), "{case}");
        }
    }

    #[tokio::test]
    async fn reading_an_unreadable_artist_is_a_store_error() {
        let drop_all = "DROP TABLE artist_albums; DROP TABLE albums; DROP TABLE artists";
        let bad_album = format!(
            "INSERT INTO albums (mbid, title) VALUES ('not-an-id', 'X'); \
             INSERT INTO artist_albums VALUES ('{}', 'not-an-id')",
            sid(1)
        );
        for (case, sql, artists, albums) in [
            (
                "artist id",
                "INSERT INTO artists (mbid, name) VALUES ('not-an-id', 'X')",
                true,
                false,
            ),
            ("country", "UPDATE artists SET country = 'g1'", true, false),
            ("album id", bad_album.as_str(), false, true),
            ("year", "UPDATE albums SET year = 70000", false, true),
            ("links table", "DROP TABLE artist_albums", false, true),
            ("artists table", drop_all, true, true),
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = open_in(&dir).await;
            let stored = artist(1, "One", vec![album(10, "Ten", Some(1993))]);
            assert!(store.insert_artist(&stored).await.expect("insert"));
            raw_exec(&dir.path().join("db.sqlite"), sql).await;

            if artists {
                let read = store.artists().await;
                assert!(matches!(read, Err(CoreError::Store)), "{case}");
            }
            if albums {
                let read = store.albums(&mbid(1)).await;
                assert!(matches!(read, Err(CoreError::Store)), "{case}");
            }
        }
    }

    #[tokio::test]
    async fn artists_migration_keeps_existing_data() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0013").await;
        raw_exec(
            &path,
            "INSERT INTO movies (tmdb_id, title, direct) VALUES (11, 'Old', 0); \
             INSERT INTO people (tmdb_id, name) VALUES (7, 'Jane'); \
             INSERT INTO person_movies (person_id, movie_id) VALUES (7, 11)",
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");

        assert_eq!(
            store.people().await.expect("people"),
            [(tmdb(7), vec![tmdb(11)])]
        );
        assert_eq!(count(&path, "SELECT COUNT(*) FROM movies").await, 1);
        assert_eq!(count(&path, "SELECT COUNT(*) FROM artists").await, 0);
        assert_eq!(count(&path, "SELECT COUNT(*) FROM albums").await, 0);
        let new = artist(1, "One", vec![album(10, "Ten", None)]);
        assert!(store.insert_artist(&new).await.expect("insert"));
    }

    async fn store_with_albums(ns: &[u8]) -> (tempfile::TempDir, std::path::PathBuf, Sqlite) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("db.sqlite");
        let store = Sqlite::open(&path).await.expect("open");
        let albums = ns.iter().map(|&n| album(n, "A", None)).collect();
        assert!(
            store
                .insert_artist(&artist(1, "One", albums))
                .await
                .expect("insert")
        );
        (dir, path, store)
    }

    async fn album_searches_sorted(store: &Sqlite) -> Vec<(MusicBrainzId, LastSearch)> {
        let mut found = store.album_searches().await.expect("searches");
        found.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
        found
    }

    async fn claim_album(store: &Sqlite, n: u8, hash: char, at: i64) -> bool {
        store
            .claim_album_download(&mbid(n), &infohash(hash), at)
            .await
            .expect("claim")
    }

    fn sent(n: u8, at_seconds: i64, hash: char) -> (MusicBrainzId, LastSearch) {
        (mbid(n), at(at_seconds, SearchOutcome::Sent(infohash(hash))))
    }

    #[tokio::test]
    async fn claim_of_an_album_in_the_library_is_refused() {
        let (_dir, path, store) = store_with_albums(&[10]).await;
        let not_found = at(10, SearchOutcome::NotFound);
        store
            .record_album_search(&mbid(10), &not_found)
            .await
            .expect("record");
        raw_exec(&path, "UPDATE albums SET in_library = 1").await;
        let claimed = claim_album(&store, 10, 'a', 30).await;
        assert_eq!(
            (claimed, album_searches_sorted(&store).await),
            (false, vec![(mbid(10), not_found)])
        );
    }

    #[tokio::test]
    async fn album_searches_migration_keeps_existing_albums() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0014").await;
        raw_exec(
            &path,
            &format!(
                "INSERT INTO artists (mbid, name) VALUES ('{}', 'One'); \
                 INSERT INTO albums (mbid, title, in_library) VALUES ('{}', 'Ten', 0); \
                 INSERT INTO albums (mbid, title, in_library) VALUES ('{}', 'Eleven', 1); \
                 INSERT INTO artist_albums (artist_id, album_id) VALUES ('{}', '{}'); \
                 INSERT INTO artist_albums (artist_id, album_id) VALUES ('{}', '{}')",
                sid(1),
                sid(10),
                sid(11),
                sid(1),
                sid(10),
                sid(1),
                sid(11)
            ),
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");

        assert_eq!(
            store.wanted_albums().await.expect("wanted"),
            [(album(10, "Ten", None), "One".to_owned())]
        );
        assert_eq!(album_searches_sorted(&store).await, []);
        let defaulted = count(&path, "SELECT COUNT(*) FROM albums WHERE search_failed = 0").await;
        assert_eq!(defaulted, 2);
        let indexed = count(
            &path,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' \
             AND name = 'artist_albums_album' AND tbl_name = 'artist_albums'",
        )
        .await;
        assert_eq!(indexed, 1);
        assert!(claim_album(&store, 10, 'a', 5).await);
        assert_eq!(album_searches_sorted(&store).await, [sent(10, 5, 'a')]);
    }

    #[tokio::test]
    async fn album_last_search_round_trips_each_outcome() {
        let (_dir, _path, store) = store_with_albums(&[10, 11, 12, 13]).await;
        store
            .record_album_search(&mbid(10), &at(10, SearchOutcome::NotFound))
            .await
            .expect("record");
        store
            .record_album_search(&mbid(11), &at(20, SearchOutcome::Failed))
            .await
            .expect("record");
        assert!(claim_album(&store, 12, 'c', 30).await);
        assert_eq!(
            album_searches_sorted(&store).await,
            [
                (mbid(10), at(10, SearchOutcome::NotFound)),
                (mbid(11), at(20, SearchOutcome::Failed)),
                sent(12, 30, 'c'),
            ]
        );
    }

    #[tokio::test]
    async fn album_search_record_leaves_a_claimed_album_and_refuses_sent() {
        let (_dir, _path, store) = store_with_albums(&[10, 11]).await;
        assert!(claim_album(&store, 10, 'a', 5).await);
        store
            .record_album_search(&mbid(10), &at(50, SearchOutcome::Failed))
            .await
            .expect("claimed");
        assert_eq!(album_searches_sorted(&store).await, [sent(10, 5, 'a')]);

        let refused = store
            .record_album_search(&mbid(11), &at(9, SearchOutcome::Sent(infohash('b'))))
            .await;
        assert!(matches!(refused, Err(CoreError::Store)));
        assert_eq!(album_searches_sorted(&store).await, [sent(10, 5, 'a')]);

        store
            .record_album_search(&mbid(99), &at(9, SearchOutcome::NotFound))
            .await
            .expect("unknown");
        assert_eq!(album_searches_sorted(&store).await, [sent(10, 5, 'a')]);
    }

    #[tokio::test]
    async fn concurrent_album_claims_have_exactly_one_winner() {
        let (_dir, _path, store) = store_with_albums(&[10]).await;
        store
            .record_album_search(&mbid(10), &at(1, SearchOutcome::Failed))
            .await
            .expect("record");
        let barrier = Arc::new(tokio::sync::Barrier::new(8));
        let tasks: Vec<_> = "01234567"
            .chars()
            .map(|c| {
                let store = store.clone();
                let barrier = Arc::clone(&barrier);
                tokio::spawn(async move {
                    let hash = infohash(c);
                    barrier.wait().await;
                    store
                        .claim_album_download(&mbid(10), &hash, 10)
                        .await
                        .map(|won| (won, hash))
                })
            })
            .collect();
        let mut winners = Vec::new();
        for task in tasks {
            let (won, hash) = task.await.expect("join").expect("claim");
            if won {
                winners.push(hash);
            }
        }
        assert_eq!(winners.len(), 1);
        assert_eq!(
            album_searches_sorted(&store).await,
            [(mbid(10), at(10, SearchOutcome::Sent(winners.remove(0))))]
        );
        assert!(!claim_album(&store, 99, 'a', 11).await);
    }

    #[tokio::test]
    async fn album_release_only_touches_its_own_claim() {
        let (_dir, path, store) = store_with_albums(&[10, 11, 12]).await;
        assert!(claim_album(&store, 10, 'a', 5).await);
        assert!(claim_album(&store, 11, 'a', 6).await);
        assert!(claim_album(&store, 12, 'c', 7).await);
        raw_exec(
            &path,
            &format!(
                "UPDATE albums SET in_library = 1 WHERE mbid = '{}'",
                sid(12)
            ),
        )
        .await;
        let claimed = [sent(10, 5, 'a'), sent(11, 6, 'a'), sent(12, 7, 'c')];
        assert_eq!(album_searches_sorted(&store).await, claimed);

        store
            .release_album_download(&mbid(10), &infohash('b'), 40)
            .await
            .expect("other hash");
        assert_eq!(album_searches_sorted(&store).await, claimed);

        store
            .release_album_download(&mbid(10), &infohash('a'), 41)
            .await
            .expect("release");
        assert_eq!(
            album_searches_sorted(&store).await,
            [
                (mbid(10), at(41, SearchOutcome::Failed)),
                sent(11, 6, 'a'),
                sent(12, 7, 'c'),
            ]
        );

        store
            .release_album_download(&mbid(12), &infohash('c'), 42)
            .await
            .expect("in library");
        assert_eq!(
            album_searches_sorted(&store).await,
            [
                (mbid(10), at(41, SearchOutcome::Failed)),
                sent(11, 6, 'a'),
                sent(12, 7, 'c'),
            ]
        );

        assert!(claim_album(&store, 10, 'd', 50).await);
        assert_eq!(
            album_searches_sorted(&store).await,
            [sent(10, 50, 'd'), sent(11, 6, 'a'), sent(12, 7, 'c')]
        );
    }

    #[tokio::test]
    async fn corrupt_album_search_rows_are_store_errors() {
        let hash = "a".repeat(40);
        let cases = [
            (
                "bad hash",
                format!(
                    "UPDATE albums SET searched_at = 5, torrent_hash = 'zz' WHERE mbid = '{}'",
                    sid(10)
                ),
            ),
            (
                "hash and failed",
                format!(
                    "UPDATE albums SET searched_at = 5, torrent_hash = '{hash}', search_failed = 1 \
                     WHERE mbid = '{}'",
                    sid(10)
                ),
            ),
            (
                "bad id",
                "INSERT INTO albums (mbid, title, searched_at) VALUES ('not-an-id', 'X', 5)"
                    .to_owned(),
            ),
            (
                "table",
                "DROP TABLE artist_albums; DROP TABLE albums".to_owned(),
            ),
        ];
        for (case, sql) in cases {
            let (_dir, path, store) = store_with_albums(&[10]).await;
            raw_exec(&path, &sql).await;
            let result = store.album_searches().await;
            assert!(matches!(result, Err(CoreError::Store)), "{case}");
        }

        let (_dir, path, store) = store_with_albums(&[10]).await;
        raw_exec(&path, "DROP TABLE artist_albums; DROP TABLE albums").await;
        let record = store
            .record_album_search(&mbid(10), &at(5, SearchOutcome::NotFound))
            .await;
        let claim = store
            .claim_album_download(&mbid(10), &infohash('a'), 5)
            .await
            .map(|_| ());
        let release = store
            .release_album_download(&mbid(10), &infohash('a'), 5)
            .await;
        let mark = store
            .mark_album_imported(&mbid(10), &infohash('a'), true)
            .await
            .map(|_| ());
        let import_failure = store
            .record_album_import_failure(&mbid(10), &infohash('a'), "boom")
            .await;
        for (case, result) in [
            ("record", record),
            ("claim", claim),
            ("release", release),
            ("mark", mark),
            ("import failure", import_failure),
        ] {
            assert!(matches!(result, Err(CoreError::Store)), "{case}");
        }
    }

    async fn album_import_rows(path: &Path) -> Vec<ImportRow> {
        sqlx::query_as(
            "SELECT mbid, in_library, needs_check, import_error FROM albums ORDER BY mbid",
        )
        .fetch_all(&mut raw(path).await)
        .await
        .expect("album import rows")
    }

    fn import_row(n: u8, in_library: i64, needs_check: i64, error: Option<&str>) -> ImportRow {
        (sid(n), in_library, needs_check, error.map(str::to_owned))
    }

    type ImportRow = (String, i64, i64, Option<String>);

    async fn mark_album(store: &Sqlite, n: u8, hash: char, needs_check: bool) -> bool {
        store
            .mark_album_imported(&mbid(n), &infohash(hash), needs_check)
            .await
            .expect("mark")
    }

    async fn fail_import(store: &Sqlite, n: u8, hash: char, error: &str) {
        store
            .record_album_import_failure(&mbid(n), &infohash(hash), error)
            .await
            .expect("import failure");
    }

    #[tokio::test]
    async fn album_imports_migration_keeps_existing_albums() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0015").await;
        raw_exec(
            &path,
            &format!(
                "INSERT INTO artists (mbid, name) VALUES ('{}', 'One'); \
                 INSERT INTO albums (mbid, title, in_library, searched_at, torrent_hash) \
                 VALUES ('{}', 'Ten', 0, 5, '{}'); \
                 INSERT INTO albums (mbid, title, in_library) VALUES ('{}', 'Eleven', 1); \
                 INSERT INTO artist_albums (artist_id, album_id) VALUES ('{}', '{}'); \
                 INSERT INTO artist_albums (artist_id, album_id) VALUES ('{}', '{}')",
                sid(1),
                sid(10),
                "a".repeat(40),
                sid(11),
                sid(1),
                sid(10),
                sid(1),
                sid(11)
            ),
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");

        assert_eq!(
            album_import_rows(&path).await,
            [import_row(10, 0, 0, None), import_row(11, 1, 0, None)]
        );
        assert_eq!(album_searches_sorted(&store).await, [sent(10, 5, 'a')]);
        let bad = sqlx::query("UPDATE albums SET needs_check = 2")
            .execute(&mut raw(&path).await)
            .await;
        assert!(bad.is_err());
        assert!(mark_album(&store, 10, 'a', true).await);
    }

    #[tokio::test]
    async fn an_imported_album_is_in_the_library_with_its_flag_and_no_error() {
        let (_dir, path, store) = store_with_albums(&[10, 11, 12]).await;
        for (n, hash) in [(10, 'a'), (11, 'b'), (12, 'c')] {
            assert!(claim_album(&store, n, hash, 5).await);
            fail_import(&store, n, hash, "boom").await;
        }

        assert!(mark_album(&store, 10, 'a', true).await);
        assert!(mark_album(&store, 11, 'b', false).await);

        assert_eq!(
            album_import_rows(&path).await,
            [
                import_row(10, 1, 1, None),
                import_row(11, 1, 0, None),
                import_row(12, 0, 0, Some("boom")),
            ]
        );
        let searches = album_searches_sorted(&store).await;
        assert_eq!(searches[0], sent(10, 5, 'a'));
        assert_eq!(searches[1], sent(11, 5, 'b'));
        assert_eq!(searches[2].1.import_error.as_deref(), Some("boom"));
        let wanted = store.wanted_albums().await.expect("wanted");
        assert_eq!(wanted, [(album(12, "A", None), "One".to_owned())]);
    }

    #[tokio::test]
    async fn marking_an_album_needs_its_own_claim_and_a_wanted_album() {
        let (_dir, path, store) = store_with_albums(&[10, 11]).await;
        assert!(claim_album(&store, 10, 'a', 5).await);
        let before = album_import_rows(&path).await;

        assert!(!mark_album(&store, 10, 'b', true).await);
        assert_eq!(album_import_rows(&path).await, before);
        assert!(!mark_album(&store, 11, 'a', true).await);
        assert_eq!(album_import_rows(&path).await, before);
        assert!(!mark_album(&store, 99, 'a', true).await);
        assert_eq!(album_import_rows(&path).await, before);

        assert!(mark_album(&store, 10, 'a', true).await);
        assert!(!mark_album(&store, 10, 'a', false).await);
        assert_eq!(
            album_import_rows(&path).await,
            [import_row(10, 1, 1, None), import_row(11, 0, 0, None)]
        );
    }

    #[tokio::test]
    async fn an_album_import_failure_needs_its_own_claim_and_a_wanted_album() {
        let (_dir, path, store) = store_with_albums(&[10, 11, 12]).await;
        for (n, hash) in [(10, 'a'), (11, 'a'), (12, 'c')] {
            assert!(claim_album(&store, n, hash, 5).await);
        }
        raw_exec(
            &path,
            &format!(
                "UPDATE albums SET in_library = 1 WHERE mbid = '{}'",
                sid(12)
            ),
        )
        .await;

        fail_import(&store, 10, 'b', "e0").await;
        assert_eq!(
            album_import_rows(&path).await,
            [
                import_row(10, 0, 0, None),
                import_row(11, 0, 0, None),
                import_row(12, 1, 0, None)
            ]
        );
        fail_import(&store, 10, 'a', "e1").await;
        let searches = album_searches_sorted(&store).await;
        assert_eq!(searches[0].1.import_error.as_deref(), Some("e1"));
        assert_eq!(searches[1].1.import_error, None);
        fail_import(&store, 12, 'c', "e3").await;
        assert_eq!(
            album_import_rows(&path).await,
            [
                import_row(10, 0, 0, Some("e1")),
                import_row(11, 0, 0, None),
                import_row(12, 1, 0, None)
            ]
        );
        fail_import(&store, 10, 'a', "e2").await;
        assert_eq!(
            album_import_rows(&path).await[0],
            import_row(10, 0, 0, Some("e2"))
        );
    }

    #[tokio::test]
    async fn a_released_or_new_album_claim_starts_with_no_error() {
        let (_dir, path, store) = store_with_albums(&[10, 11]).await;
        assert!(claim_album(&store, 10, 'a', 5).await);
        fail_import(&store, 10, 'a', "e").await;
        store
            .release_album_download(&mbid(10), &infohash('a'), 6)
            .await
            .expect("release");
        assert_eq!(
            album_searches_sorted(&store).await,
            [(mbid(10), at(6, SearchOutcome::Failed))]
        );

        raw_exec(
            &path,
            &format!(
                "UPDATE albums SET import_error = 'old' WHERE mbid = '{}'",
                sid(11)
            ),
        )
        .await;
        assert!(claim_album(&store, 11, 'b', 7).await);
        let searches = album_searches_sorted(&store).await;
        assert_eq!(searches[1], sent(11, 7, 'b'));
    }

    type AlbumLibraryRow = (String, i64, Option<String>);

    async fn album_library_rows(path: &Path) -> Vec<AlbumLibraryRow> {
        sqlx::query_as("SELECT mbid, in_library, library_path FROM albums ORDER BY mbid")
            .fetch_all(&mut raw(path).await)
            .await
            .expect("album library rows")
    }

    fn lrow(n: u8, in_library: i64, folder: Option<&str>) -> AlbumLibraryRow {
        (sid(n), in_library, folder.map(Into::into))
    }

    async fn migrate_with(
        store: &Sqlite,
        artist: &Artist,
        folders: &[(u8, &str)],
    ) -> Result<(), CoreError> {
        let folders: Vec<_> = folders
            .iter()
            .map(|&(n, folder)| (mbid(n), folder.to_owned()))
            .collect();
        store.migrate_artist(artist, &folders).await
    }

    async fn wanted_ids(store: &Sqlite) -> Vec<MusicBrainzId> {
        store
            .wanted_albums()
            .await
            .expect("wanted")
            .into_iter()
            .map(|(album, _)| album.id)
            .collect()
    }

    #[tokio::test]
    async fn artist_migration_subscribes_and_puts_album_folders_in_the_library() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        assert!(
            store
                .insert_artist(&artist(2, "Two", vec![album(12, "Twelve", None)]))
                .await
                .expect("insert")
        );
        let mut one = artist(
            1,
            "One",
            vec![
                album(10, "Ten", Some(2001)),
                album(11, "Eleven", None),
                album(13, "Thirteen", Some(2003)),
            ],
        );
        one.summary.kind = Some("Group".into());
        one.summary.country = CountryCode::parse("GB");
        one.summary.disambiguation = Some("the band".into());
        let folders = [
            (10, "/music/One/Ten"),
            (12, "/music/Two/Twelve"),
            (13, "/music/One/Thirteen"),
        ];
        migrate_with(&store, &one, &folders).await.expect("migrate");

        assert_eq!(
            artist_rows(&path).await,
            [
                (
                    sid(1),
                    "One".to_owned(),
                    Some("Group".to_owned()),
                    Some("gb".to_owned()),
                    Some("the band".to_owned())
                ),
                (sid(2), "Two".to_owned(), None, None, None),
            ]
        );
        assert_eq!(
            album_library_rows(&path).await,
            [
                lrow(10, 1, Some("/music/One/Ten")),
                lrow(11, 0, None),
                lrow(12, 0, None),
                lrow(13, 1, Some("/music/One/Thirteen")),
            ]
        );
        assert_eq!(
            artist_album_links(&path).await,
            [link(1, 10), link(1, 11), link(1, 13), link(2, 12)]
        );
        let in_library = AlbumState::InLibrary { needs_check: false };
        assert_eq!(
            store.albums(&mbid(1)).await.expect("albums"),
            Some(vec![
                (album(10, "Ten", Some(2001)), in_library.clone()),
                (album(13, "Thirteen", Some(2003)), in_library),
                (album(11, "Eleven", None), wanted()),
            ])
        );
        assert_eq!(wanted_ids(&store).await, [mbid(11), mbid(12)]);
    }

    #[tokio::test]
    async fn migrating_an_artist_twice_duplicates_nothing_and_keeps_the_first_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let one = artist(1, "One", vec![album(10, "Ten", None)]);
        for folders in [&[(10, "/a")][..], &[(10, "/b")], &[]] {
            migrate_with(&store, &one, folders).await.expect("migrate");
        }
        assert_eq!(
            artist_rows(&path).await,
            [(sid(1), "One".to_owned(), None, None, None)]
        );
        assert_eq!(album_library_rows(&path).await, [lrow(10, 1, Some("/a"))]);
        assert_eq!(artist_album_links(&path).await, [link(1, 10)]);
    }

    #[tokio::test]
    async fn artist_migration_keeps_an_existing_subscriptions_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let old = artist(
            3,
            "Old name",
            vec![
                album(30, "Old title", None),
                album(32, "C", None),
                album(33, "I", None),
            ],
        );
        assert!(store.insert_artist(&old).await.expect("insert"));
        assert!(claim_album(&store, 32, 'c', 7).await);
        assert!(claim_album(&store, 33, 'd', 7).await);
        assert!(mark_album(&store, 33, 'd', false).await);
        let new = artist(
            3,
            "New name",
            vec![
                album(30, "New title", Some(2001)),
                album(31, "New", None),
                album(32, "C", None),
                album(33, "I", None),
            ],
        );
        migrate_with(&store, &new, &[(32, "/music/C"), (33, "/music/I")])
            .await
            .expect("migrate");

        assert_eq!(artist_rows(&path).await[0].1, "Old name");
        assert_eq!(
            album_rows(&path).await,
            [
                arow(30, "New title", Some(2001), 0),
                arow(31, "New", None, 0),
                arow(32, "C", None, 1),
                arow(33, "I", None, 1),
            ]
        );
        assert_eq!(
            album_library_rows(&path).await[2..],
            [lrow(32, 1, Some("/music/C")), lrow(33, 1, None)]
        );
        assert_eq!(
            album_searches_sorted(&store).await,
            [sent(32, 7, 'c'), sent(33, 7, 'd')]
        );
        assert!(!mark_album(&store, 32, 'c', false).await);
    }

    type FailRow<'a> = (
        &'a str,
        &'a str,
        Option<Artist>,
        Artist,
        &'a [(u8, &'a str)],
        &'a [AlbumLibraryRow],
        &'a [String],
        &'a [(String, String)],
    );

    #[tokio::test]
    async fn failed_artist_migration_changes_nothing() {
        let rows: [FailRow<'_>; 4] = [
            (
                "folder refused",
                "UPDATE OF library_path ON albums",
                None,
                artist(1, "One", vec![album(10, "Ten", None)]),
                &[(10, "/a")],
                &[],
                &[],
                &[],
            ),
            (
                "existing kept",
                "UPDATE OF library_path ON albums",
                Some(artist(4, "Four", vec![album(40, "Forty", None)])),
                artist(
                    4,
                    "Four",
                    vec![album(40, "Forty", None), album(41, "Forty-one", None)],
                ),
                &[(40, "/a")],
                &[lrow(40, 0, None)],
                &[sid(4)],
                &[link(4, 40)],
            ),
            (
                "album refused",
                "INSERT ON albums",
                None,
                artist(1, "One", vec![album(10, "Ten", None)]),
                &[],
                &[],
                &[],
                &[],
            ),
            (
                "artist refused",
                "INSERT ON artists",
                None,
                artist(1, "One", vec![]),
                &[],
                &[],
                &[],
                &[],
            ),
        ];
        for (name, what, seed, migrated, folders, library, artists, links) in rows {
            let dir = tempfile::tempdir().expect("tempdir");
            let store = open_in(&dir).await;
            let path = dir.path().join("db.sqlite");
            if let Some(seed) = seed {
                assert!(store.insert_artist(&seed).await.expect("seed"), "{name}");
            }
            raw_exec(
                &path,
                &format!(
                    "CREATE TRIGGER refuse BEFORE {what} BEGIN SELECT RAISE(ABORT, 'no'); END"
                ),
            )
            .await;
            let result = migrate_with(&store, &migrated, folders).await;
            assert!(matches!(result, Err(CoreError::Store)), "{name}");
            assert_eq!(album_library_rows(&path).await, library, "{name}");
            let ids: Vec<String> = artist_rows(&path)
                .await
                .into_iter()
                .map(|row| row.0)
                .collect();
            assert_eq!(ids, artists, "{name}");
            assert_eq!(artist_album_links(&path).await, links, "{name}");
        }
    }

    #[tokio::test]
    async fn album_library_path_schema_change_keeps_existing_albums() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0018").await;
        raw_exec(
            &path,
            &format!(
                "INSERT INTO artists (mbid, name) VALUES ('{one}', 'One'); \
                 INSERT INTO albums (mbid, title, in_library) VALUES ('{a}', 'In', 1); \
                 INSERT INTO albums (mbid, title, searched_at, torrent_hash) \
                 VALUES ('{b}', 'Claimed', 5, '{hash}'); \
                 INSERT INTO albums (mbid, title) VALUES ('{c}', 'Plain'); \
                 INSERT INTO artist_albums (artist_id, album_id) \
                 VALUES ('{one}', '{a}'), ('{one}', '{b}'), ('{one}', '{c}')",
                one = sid(1),
                a = sid(10),
                b = sid(11),
                c = sid(12),
                hash = "a".repeat(40),
            ),
        )
        .await;
        let store = Sqlite::open(&path).await.expect("open");
        assert_eq!(
            album_library_rows(&path).await,
            [lrow(10, 1, None), lrow(11, 0, None), lrow(12, 0, None)]
        );
        assert_eq!(wanted_ids(&store).await, [mbid(11), mbid(12)]);
        assert_eq!(album_searches_sorted(&store).await, [sent(11, 5, 'a')]);

        let one = artist(
            1,
            "One",
            vec![
                album(10, "In", None),
                album(11, "Claimed", None),
                album(12, "Plain", None),
            ],
        );
        migrate_with(&store, &one, &[(10, "/x"), (12, "/z")])
            .await
            .expect("migrate");
        assert_eq!(
            album_library_rows(&path).await,
            [
                lrow(10, 1, None),
                lrow(11, 0, None),
                lrow(12, 1, Some("/z"))
            ]
        );
    }

    /// Episode `a`, Movie `b` and Album `c`, each claimed.
    async fn claim_one_of_each(store: &Sqlite) {
        assert!(
            store
                .insert_show(&show(1, "Show", vec![episode(1, 1, "a", None)]))
                .await
                .expect("show")
        );
        store
            .insert_movie(&movie(2, "Movie", [None, None, None]))
            .await
            .expect("movie");
        store
            .insert_artist(&artist(1, "One", vec![album(1, "A", None)]))
            .await
            .expect("artist");
        claim(store, 1, 1, 1, 'a').await;
        assert!(claim_movie(store, 2, 'b', 10).await);
        assert!(claim_album(store, 1, 'c', 10).await);
    }

    /// The Episode's, the Movie's and the Album's outcomes.
    async fn outcomes_of_each(store: &Sqlite) -> Vec<SearchOutcome> {
        let episodes = searches_of(store).await;
        let movies = movie_searches_sorted(store).await;
        let albums = album_searches_sorted(store).await;
        let episodes = episodes.into_iter().map(|(_, _, last)| last);
        let movies = movies.into_iter().map(|(_, last)| last);
        let albums = albums.into_iter().map(|(_, last)| last);
        episodes
            .chain(movies)
            .chain(albums)
            .map(|last| last.outcome)
            .collect()
    }

    fn all_sent() -> Vec<SearchOutcome> {
        ['a', 'b', 'c']
            .map(|c| SearchOutcome::Sent(infohash(c)))
            .to_vec()
    }

    fn all_failed() -> Vec<SearchOutcome> {
        vec![SearchOutcome::Failed; 3]
    }

    fn each_hash() -> [InfoHash; 3] {
        ['a', 'b', 'c'].map(infohash)
    }

    #[tokio::test]
    async fn download_missing_for_the_whole_period_is_failed_and_claimable_again() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        claim_one_of_each(&store).await;
        assert!(
            store
                .insert_show(&show(2, "Kept", vec![episode(1, 1, "a", None)]))
                .await
                .expect("show")
        );
        claim(&store, 2, 1, 1, 'd').await;
        let mut missing = each_hash().to_vec();
        missing.push(infohash('d'));
        store
            .record_missing(&missing, 100, -3500)
            .await
            .expect("first");
        store
            .mark_imported(tmdb(2), s1(), e1(), &infohash('d'))
            .await
            .expect("import");
        let mut sent = store.sent_downloads().await.expect("sent");
        sent.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        drop(store);
        let store = open_in(&dir).await;

        store
            .record_missing(&missing, 3700, 100)
            .await
            .expect("last");

        assert_eq!(outcomes_of_each(&store).await, all_failed());
        let kept = store.searches(tmdb(2)).await.expect("kept");
        assert_eq!(kept[0].2.outcome, SearchOutcome::Sent(infohash('d')));
        assert_eq!(sent, each_hash());
        claim(&store, 1, 1, 1, 'a').await;
        assert!(claim_movie(&store, 2, 'b', 20).await);
        assert!(claim_album(&store, 1, 'c', 20).await);
    }

    #[tokio::test]
    async fn download_left_out_of_the_missing_ones_starts_over() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        claim_one_of_each(&store).await;
        store
            .record_missing(&each_hash(), 0, -3600)
            .await
            .expect("missing");
        store
            .record_missing(&[], 1800, -1800)
            .await
            .expect("listed");
        store
            .record_missing(&each_hash(), 3600, 0)
            .await
            .expect("missing again");
        assert_eq!(outcomes_of_each(&store).await, all_sent());

        store
            .record_missing(&each_hash(), 7200, 3600)
            .await
            .expect("an hour on");

        assert_eq!(outcomes_of_each(&store).await, all_failed());
    }

    #[tokio::test]
    async fn new_claim_under_the_same_hash_starts_a_new_period() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        claim_one_of_each(&store).await;
        store
            .record_missing(&each_hash(), 0, -3600)
            .await
            .expect("missing");
        store
            .release_download(tmdb(1), s1(), e1(), &infohash('a'), 10)
            .await
            .expect("release Episode");
        store
            .release_movie_download(tmdb(2), &infohash('b'), 10)
            .await
            .expect("release Movie");
        store
            .release_album_download(&mbid(1), &infohash('c'), 10)
            .await
            .expect("release Album");
        claim(&store, 1, 1, 1, 'a').await;
        assert!(claim_movie(&store, 2, 'b', 10).await);
        assert!(claim_album(&store, 1, 'c', 10).await);

        store
            .record_missing(&each_hash(), 3600, 0)
            .await
            .expect("missing again");
        assert_eq!(outcomes_of_each(&store).await, all_sent());
        store
            .record_missing(&each_hash(), 7200, 3600)
            .await
            .expect("an hour on");

        assert_eq!(outcomes_of_each(&store).await, all_failed());
    }

    #[tokio::test]
    async fn lost_movie_nobody_wants_is_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let wanted = movie(11, "Covered", [None, None, None]);
        assert!(subscribe_person(&store, 1, &[wanted]).await);
        assert!(claim_movie(&store, 11, 'a', 10).await);
        assert!(store.delete_person(tmdb(1)).await.expect("remove"));
        assert_eq!(movie_ids(&store).await, [11]);
        store
            .record_missing(&[infohash('a')], 0, -3600)
            .await
            .expect("missing");

        store
            .record_missing(&[infohash('a')], 3600, 0)
            .await
            .expect("lost");

        assert_eq!(movie_ids(&store).await, Vec::<u32>::new());
    }

    #[tokio::test]
    async fn failed_missing_record_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        claim_one_of_each(&store).await;
        store
            .record_missing(&each_hash(), 0, -3600)
            .await
            .expect("missing");
        raw_exec(
            &dir.path().join("db.sqlite"),
            "CREATE TRIGGER no_albums BEFORE UPDATE ON albums BEGIN SELECT RAISE(ABORT, 'no'); END",
        )
        .await;

        let result = store.record_missing(&each_hash(), 3600, 0).await;

        assert!(matches!(result, Err(CoreError::Store)), "{result:?}");
        assert_eq!(outcomes_of_each(&store).await, all_sent());
    }

    #[tokio::test]
    async fn missing_downloads_migration_keeps_existing_claims() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0020").await;
        raw_exec(
            &path,
            &format!(
                "INSERT INTO shows (tmdb_id, title) VALUES (1, 'Show');
                 INSERT INTO episodes (show_id, season, number, title, searched_at, torrent_hash) \
                 VALUES (1, 1, 1, 'a', 10, '{a}');
                 INSERT INTO movies (tmdb_id, title, searched_at, torrent_hash) \
                 VALUES (2, 'Movie', 10, '{b}');
                 INSERT INTO albums (mbid, title, searched_at, torrent_hash) \
                 VALUES ('{album}', 'A', 10, '{c}');",
                a = infohash('a').as_str(),
                b = infohash('b').as_str(),
                c = infohash('c').as_str(),
                album = mbid(1).as_str(),
            ),
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");

        let unset = count(
            &path,
            "SELECT (SELECT COUNT(*) FROM episodes WHERE missing_since IS NULL) \
             + (SELECT COUNT(*) FROM movies WHERE missing_since IS NULL) \
             + (SELECT COUNT(*) FROM albums WHERE missing_since IS NULL)",
        )
        .await;
        assert_eq!(unset, 3);
        assert_eq!(outcomes_of_each(&store).await, all_sent());
    }

    async fn wanted_of(store: &Sqlite, id: u32) -> Option<WantedEpisodes> {
        store.wanted_episodes(tmdb(id)).await.expect("wanted")
    }

    #[tokio::test]
    async fn wanted_from_migration_keeps_existing_shows_wanting_everything() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = migrate_before(&dir, "0021").await;
        raw_exec(
            &path,
            "INSERT INTO shows (tmdb_id, title) VALUES (1, 'Old'); \
             INSERT INTO episodes (show_id, season, number, title, air_date) \
             VALUES (1, 1, 1, 'Pilot', '2020-01-02')",
        )
        .await;

        let store = Sqlite::open(&path).await.expect("upgrade");

        assert_eq!(wanted_of(&store, 1).await, Some(WantedEpisodes::Everything));
        assert_eq!(
            episodes_of(&store, 1).await,
            Some(vec![(episode(1, 1, "Pilot", Some("2020-01-02")), false)])
        );
    }

    #[tokio::test]
    async fn new_and_migrated_shows_want_everything() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let added = show(1, "Added", vec![]);
        assert!(store.insert_show(&added).await.expect("insert"));
        let migrated = show(2, "Migrated", vec![]);
        store.migrate_show(&migrated, &[]).await.expect("migrate");
        for id in [1, 2] {
            assert_eq!(
                wanted_of(&store, id).await,
                Some(WantedEpisodes::Everything)
            );
        }
    }

    #[tokio::test]
    async fn stored_date_is_read_and_an_unreadable_one_is_a_store_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let path = dir.path().join("db.sqlite");
        let added = show(1, "Added", vec![]);
        assert!(store.insert_show(&added).await.expect("insert"));

        raw_exec(&path, "UPDATE shows SET wanted_from = '2024-06-15'").await;
        let from = AirDate::parse("2024-06-15").expect("date");
        assert_eq!(
            wanted_of(&store, 1).await,
            Some(WantedEpisodes::AiringFrom(from))
        );

        raw_exec(&path, "UPDATE shows SET wanted_from = 'soon'").await;
        let result = store.wanted_episodes(tmdb(1)).await;
        assert!(matches!(result, Err(CoreError::Store)), "{result:?}");
        assert_eq!(wanted_of(&store, 2).await, None);
    }

    #[tokio::test]
    async fn lost_download_of_a_left_out_episode_is_released() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let aired = episode(1, 1, "Pilot", Some("2024-06-01"));
        let added = show(1, "Show", vec![aired.clone()]);
        assert!(store.insert_show(&added).await.expect("insert"));
        claim(&store, 1, 1, 1, 'a').await;
        raw_exec(
            &dir.path().join("db.sqlite"),
            "UPDATE shows SET wanted_from = '2024-06-15'",
        )
        .await;
        let hash = infohash('a');
        let missing = std::slice::from_ref(&hash);

        for (at, lost_before) in [(0, -3600), (3599, -1)] {
            store
                .record_missing(missing, at, lost_before)
                .await
                .expect("missing");
        }
        assert_eq!(store.sent_downloads().await.expect("sent"), missing);
        let searches = store.searches(tmdb(1)).await.expect("searches");
        assert_eq!(searches[0].2.outcome, SearchOutcome::Sent(hash.clone()));

        store.record_missing(missing, 3600, 0).await.expect("lost");

        assert_eq!(store.sent_downloads().await.expect("sent"), []);
        assert_eq!(episodes_of(&store, 1).await, Some(vec![(aired, false)]));
        let released = LastSearch {
            at: 3600,
            outcome: SearchOutcome::Failed,
            import_error: None,
        };
        assert_eq!(
            store.searches(tmdb(1)).await.expect("searches"),
            [(s1(), e1(), released)]
        );
        let from = AirDate::parse("2024-06-15").expect("date");
        assert_eq!(
            wanted_of(&store, 1).await,
            Some(WantedEpisodes::AiringFrom(from))
        );
    }

    fn airing_from(day: &str) -> WantedEpisodes {
        WantedEpisodes::AiringFrom(AirDate::parse(day).expect("date"))
    }

    async fn set_wanted(store: &Sqlite, id: u32, wanted: WantedEpisodes) -> bool {
        store
            .set_wanted_episodes(tmdb(id), wanted)
            .await
            .expect("set")
    }

    #[tokio::test]
    async fn first_date_is_kept_until_everything() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        let (first, second) = (airing_from("2024-06-15"), airing_from("2024-06-20"));

        assert!(set_wanted(&store, 1, first).await);
        assert!(set_wanted(&store, 1, second).await);
        assert_eq!(wanted_of(&store, 1).await, Some(first));
        assert!(set_wanted(&store, 1, WantedEpisodes::Everything).await);
        assert_eq!(wanted_of(&store, 1).await, Some(WantedEpisodes::Everything));
        assert!(set_wanted(&store, 1, second).await);
        assert_eq!(wanted_of(&store, 1).await, Some(second));
        assert!(!set_wanted(&store, 2, first).await);
    }

    #[tokio::test]
    async fn choice_survives_reopening_a_refresh_and_a_migration() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_episodes(&dir).await;
        claim(&store, 1, 1, 1, 'a').await;
        let from = airing_from("2024-06-15");
        assert!(set_wanted(&store, 1, from).await);
        drop(store);

        let store = open_in(&dir).await;
        assert_eq!(wanted_of(&store, 1).await, Some(from));
        let episodes = vec![episode(1, 1, "a", Some("2024-06-01"))];
        assert!(
            store
                .update_episodes(tmdb(1), &episodes)
                .await
                .expect("refresh")
        );
        assert_eq!(wanted_of(&store, 1).await, Some(from));
        store
            .migrate_show(&show(1, "Show", episodes), &[])
            .await
            .expect("migrate");
        assert_eq!(wanted_of(&store, 1).await, Some(from));
        assert_eq!(
            searches_of(&store).await,
            [(s1(), e1(), at(10, SearchOutcome::Sent(infohash('a'))))]
        );
    }

    #[tokio::test]
    async fn resubscribing_wants_everything() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let added = show(1, "Show", vec![]);
        assert!(store.insert_show(&added).await.expect("insert"));
        assert!(set_wanted(&store, 1, airing_from("2024-06-15")).await);
        store.delete_show(tmdb(1)).await.expect("delete");

        let inserted = store.insert_show(&added).await.expect("insert again");

        assert_eq!(wanted_of(&store, 1).await, Some(WantedEpisodes::Everything));
        assert!(inserted);
    }

    #[tokio::test]
    async fn subscribing_again_keeps_the_choice() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let added = show(1, "Show", vec![]);
        assert!(store.insert_show(&added).await.expect("insert"));
        let from = airing_from("2024-06-15");
        assert!(set_wanted(&store, 1, from).await);

        let inserted = store.insert_show(&added).await.expect("insert again");

        assert_eq!(wanted_of(&store, 1).await, Some(from));
        assert!(!inserted);
    }

    #[tokio::test]
    async fn claim_of_a_left_out_episode_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let episodes = vec![
            episode(1, 1, "a", Some("2024-06-14")),
            episode(1, 2, "b", Some("2024-06-15")),
            episode(1, 3, "c", None),
        ];
        let added = show(1, "Show", episodes);
        assert!(store.insert_show(&added).await.expect("insert"));
        assert!(set_wanted(&store, 1, airing_from("2024-06-15")).await);

        let claimed = store
            .claim_download(tmdb(1), s1(), e1(), &infohash('a'), 10)
            .await
            .expect("claim");

        assert!(!claimed);
        assert_eq!(searches_of(&store).await, []);
        claim(&store, 1, 1, 2, 'b').await;
        claim(&store, 1, 1, 3, 'c').await;
        assert!(set_wanted(&store, 1, WantedEpisodes::Everything).await);
        claim(&store, 1, 1, 1, 'a').await;
    }

    async fn put(store: &Sqlite, show_id: u32, files: &[(u16, &str)]) {
        let episodes = files.iter().map(|&(n, _)| episode(1, n, "", None));
        let files: Vec<_> = files
            .iter()
            .map(|&(n, path)| (s1(), EpisodeNumber::new(n), path.to_owned()))
            .collect();
        let saved = store
            .save_scanned_show(
                &show(show_id, "", episodes.collect()),
                &files,
                Some(WantedEpisodes::Everything),
            )
            .await
            .expect("save");
        assert!(saved.is_some());
    }

    async fn shows_under(store: &Sqlite, prefix: &str) -> Vec<u32> {
        let ids = store.shows_with_files_under(prefix).await.expect("shows");
        let mut ids: Vec<_> = ids.into_iter().map(TmdbId::get).collect();
        ids.sort_unstable();
        ids
    }

    #[tokio::test]
    async fn a_recorded_path_is_compared_as_plain_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let paths = [
            "/tv/100% x/a",
            "/tv/100 and x/a",
            "/tv/a_b/a",
            "/tv/aXb/a",
            "/tv/A_B/a",
            "/tv/Pokémon/a",
        ];
        for (id, path) in (1..).zip(paths) {
            put(&store, id, &[(1, path)]).await;
        }
        for (prefix, expected) in [("/tv/100% x/", 1), ("/tv/a_b/", 3), ("/tv/Pokémon/", 6)] {
            assert_eq!(shows_under(&store, prefix).await, [expected], "{prefix}");
        }
    }

    #[tokio::test]
    async fn each_show_with_a_recorded_path_is_listed_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        put(&store, 1, &[(1, "/tv/a/1"), (2, "/tv/a/2")]).await;
        assert_eq!(shows_under(&store, "/tv/a/").await, [1]);
        put(&store, 2, &[(1, "/tv/a/3")]).await;
        assert_eq!(shows_under(&store, "/tv/a/").await, [1, 2]);
        raw_exec(
            &dir.path().join("db.sqlite"),
            "UPDATE episodes SET library_path = NULL WHERE show_id = 2",
        )
        .await;
        assert_eq!(shows_under(&store, "/tv/a/").await, [1]);
    }

    #[tokio::test]
    async fn a_migrated_path_is_found_by_its_library_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        let mapping = PathMapping::new("/sonarr", "/data/tv").expect("mapping");
        let path = library_file(
            "/sonarr/Show//S01E01.mkv",
            Some(&mapping),
            Path::new("/data/tv"),
        )
        .expect("path");
        let new = show(1, "Show", vec![episode(1, 1, "a", None)]);
        store
            .migrate_show(&new, &[(s1(), e1(), path)])
            .await
            .expect("migrate");
        assert_eq!(shows_under(&store, "/data/tv/Show/").await, [1]);
        assert_eq!(shows_under(&store, "/sonarr/Show/").await, [0; 0]);
    }

    #[tokio::test]
    async fn unsubscribing_removes_the_recorded_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = open_in(&dir).await;
        put(&store, 1, &[(1, "/tv/a/1")]).await;
        assert_eq!(shows_under(&store, "/tv/a/").await, [1]);
        store.delete_show(tmdb(1)).await.expect("delete");
        let again = show(1, "", vec![episode(1, 1, "", None)]);
        store.insert_show(&again).await.expect("insert");
        assert_eq!(shows_under(&store, "/tv/a/").await, [0; 0]);
    }
}
