//! Movies and the digital and physical release dates that decide when they are out.

use crate::{AirDate, Error, InfoHash, LastSearch, Metadata, TmdbId};

/// What a search lists and a subscription shows for a Movie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieSummary {
    pub id: TmdbId,
    pub title: String,
    pub release_date: Option<AirDate>,
    pub poster_url: Option<String>,
}

/// A Movie with its digital and physical release dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Movie {
    pub summary: MovieSummary,
    pub digital_release: Option<AirDate>,
    pub physical_release: Option<AirDate>,
}

impl Movie {
    /// The primary release year, else the year of the earlier of the digital and physical dates.
    #[must_use]
    pub fn year(&self) -> Option<u16> {
        self.summary
            .release_date
            .or_else(|| {
                [self.digital_release, self.physical_release]
                    .into_iter()
                    .flatten()
                    .min()
            })
            .map(AirDate::year)
    }
}

/// Persistence port for Movie Subscriptions: a stored Movie is a Subscription.
pub trait MovieStore: Send + Sync + 'static {
    /// `false`, nothing changed, if the id is stored. Atomic: of concurrent calls for one id, one returns `true`.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn insert_movie(&self, movie: &Movie) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Sets title, dates and poster of a stored Movie; `false`, nothing changed, if not stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn update_movie(&self, movie: &Movie) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Ordered by title, then id. An unreadable stored date is a store error.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn list_movies(&self) -> impl Future<Output = Result<Vec<Movie>, Error>> + Send;
    /// Each Movie's last search, in no set order; never-searched Movies are absent. The import
    /// error is always `None`.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn movie_searches(
        &self,
    ) -> impl Future<Output = Result<Vec<(TmdbId, LastSearch)>, Error>> + Send;
    /// Records a `NotFound` or `Failed` search. A claimed Movie and an unknown one are left
    /// as they were, with `Ok`.
    ///
    /// # Errors
    /// `Store` for a `Sent` outcome, because only a claim sets a hash, or if the store fails.
    fn record_movie_search(
        &self,
        id: TmdbId,
        search: &LastSearch,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Atomically claims the Movie under `hash`; `true` only for the one caller that finds it
    /// unclaimed. Of concurrent claims, exactly one wins. `false` for a claimed or unknown Movie.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn claim_movie_download(
        &self,
        id: TmdbId,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Gives up a claim after a failed add: if the Movie is claimed under `hash`, clears it and
    /// records a `Failed` search at `at`. Any other claim is left as it was.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn release_movie_download(
        &self,
        id: TmdbId,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// Whether a Movie is out: a digital or physical release date has passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovieStatus {
    Released,
    NotReleased,
}

impl MovieStatus {
    /// A release date of `today` already counts as passed; a Movie with no dates is not out.
    #[must_use]
    pub fn of(digital: Option<AirDate>, physical: Option<AirDate>, today: AirDate) -> Self {
        if [digital, physical]
            .into_iter()
            .flatten()
            .any(|date| date <= today)
        {
            Self::Released
        } else {
            Self::NotReleased
        }
    }
}

/// Searches, subscribes to and lists Movies.
#[derive(Debug)]
pub struct Movies<M, S> {
    metadata: M,
    store: S,
    now: fn() -> i64,
}

impl<M: Metadata, S: MovieStore> Movies<M, S> {
    /// `now` supplies the unix time in seconds.
    pub fn new(metadata: M, store: S, now: fn() -> i64) -> Self {
        Self {
            metadata,
            store,
            now,
        }
    }

    /// Searches the metadata source for Movies matching the trimmed query.
    ///
    /// # Errors
    /// `EmptyQuery` for a blank query, before the source is asked, or a metadata error.
    pub async fn search(&self, query: &str) -> Result<Vec<MovieSummary>, Error> {
        let query = query.trim();
        if query.is_empty() {
            return Err(Error::EmptyQuery);
        }
        self.metadata.search_movies(query).await
    }

    /// Subscribes to a Movie; `false`, nothing changed, if already subscribed.
    ///
    /// # Errors
    /// `UnknownMovie` if the source has no such Movie, or a metadata or store error.
    pub async fn subscribe(&self, id: TmdbId) -> Result<bool, Error> {
        let movie = self.metadata.movie(id).await?.ok_or(Error::UnknownMovie)?;
        self.store.insert_movie(&movie).await
    }

    /// Refreshes each subscribed Movie's title, dates and poster from the metadata source.
    /// A Movie the source fails on or no longer has is skipped; the others are still refreshed.
    ///
    /// # Errors
    /// A store error at once, else the first metadata error after every Movie was tried.
    pub async fn refresh(&self) -> Result<(), Error> {
        let mut failure = None;
        for row in self.store.list_movies().await? {
            match self.metadata.movie(row.summary.id).await {
                Ok(Some(movie)) => {
                    self.store.update_movie(&movie).await?;
                }
                Ok(None) => {}
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// The subscribed Movies, ordered as the store lists them, each with its release status today.
    ///
    /// # Errors
    /// `Clock` if the clock is out of range, or a store error.
    pub async fn list(&self) -> Result<Vec<(Movie, MovieStatus)>, Error> {
        let today = AirDate::from_unix_secs((self.now)()).ok_or(Error::Clock)?;
        let movies = self.store.list_movies().await?;
        Ok(movies
            .into_iter()
            .map(|movie| {
                let status = MovieStatus::of(movie.digital_release, movie.physical_release, today);
                (movie, status)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::{Show, ShowSummary, block_on};

    const MAY_31: i64 = 1_717_156_800;
    const JUNE_1: i64 = 1_717_243_200;

    thread_local!(static CLOCK: Cell<i64> = const { Cell::new(MAY_31) });

    fn clock() -> i64 {
        CLOCK.get()
    }

    fn fixed() -> i64 {
        JUNE_1
    }

    fn out_of_range() -> i64 {
        i64::MAX
    }

    #[derive(Clone, Default)]
    struct FakeMovieMetadata {
        movies: Vec<Movie>,
        queries: Arc<Mutex<Vec<String>>>,
        failing: Vec<TmdbId>,
        asked: Arc<Mutex<Vec<TmdbId>>>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl Metadata for FakeMovieMetadata {
        async fn search_shows(&self, _query: &str) -> Result<Vec<ShowSummary>, Error> {
            Ok(Vec::new())
        }
        async fn show(&self, _id: TmdbId) -> Result<Option<Show>, Error> {
            Ok(None)
        }
        async fn search_movies(&self, query: &str) -> Result<Vec<MovieSummary>, Error> {
            self.queries.lock().expect("lock").push(query.to_owned());
            Ok(self.movies.iter().map(|m| m.summary.clone()).collect())
        }
        async fn movie(&self, id: TmdbId) -> Result<Option<Movie>, Error> {
            self.asked.lock().expect("lock").push(id);
            if self.failing.contains(&id) {
                return Err(Error::Metadata);
            }
            Ok(self.movies.iter().find(|m| m.summary.id == id).cloned())
        }
    }

    #[derive(Clone, Default)]
    struct FakeMovieStore {
        rows: Arc<Mutex<Vec<Movie>>>,
        fail_insert: bool,
        fail_list: bool,
        fail_update: bool,
        updated: Arc<Mutex<Vec<TmdbId>>>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl MovieStore for FakeMovieStore {
        async fn insert_movie(&self, movie: &Movie) -> Result<bool, Error> {
            if self.fail_insert {
                return Err(Error::Store);
            }
            let mut rows = self.rows.lock().expect("lock");
            if rows.iter().any(|m| m.summary.id == movie.summary.id) {
                return Ok(false);
            }
            rows.push(movie.clone());
            Ok(true)
        }
        async fn update_movie(&self, movie: &Movie) -> Result<bool, Error> {
            if self.fail_update {
                return Err(Error::Store);
            }
            self.updated.lock().expect("lock").push(movie.summary.id);
            let mut rows = self.rows.lock().expect("lock");
            let Some(row) = rows.iter_mut().find(|m| m.summary.id == movie.summary.id) else {
                return Ok(false);
            };
            *row = movie.clone();
            Ok(true)
        }
        async fn list_movies(&self) -> Result<Vec<Movie>, Error> {
            if self.fail_list {
                return Err(Error::Store);
            }
            Ok(self.rows.lock().expect("lock").clone())
        }
        async fn movie_searches(&self) -> Result<Vec<(TmdbId, LastSearch)>, Error> {
            Ok(Vec::new())
        }
        async fn record_movie_search(&self, _: TmdbId, _: &LastSearch) -> Result<(), Error> {
            Ok(())
        }
        async fn claim_movie_download(
            &self,
            _: TmdbId,
            _: &InfoHash,
            _: i64,
        ) -> Result<bool, Error> {
            Ok(false)
        }
        async fn release_movie_download(
            &self,
            _: TmdbId,
            _: &InfoHash,
            _: i64,
        ) -> Result<(), Error> {
            Ok(())
        }
    }

    fn movies(
        metadata: &FakeMovieMetadata,
        store: &FakeMovieStore,
        now: fn() -> i64,
    ) -> Movies<FakeMovieMetadata, FakeMovieStore> {
        CLOCK.set(MAY_31);
        Movies::new(metadata.clone(), store.clone(), now)
    }

    fn statuses(movies: &Movies<FakeMovieMetadata, FakeMovieStore>) -> Vec<MovieStatus> {
        block_on(movies.list())
            .expect("list")
            .into_iter()
            .map(|(_, status)| status)
            .collect()
    }

    fn stored_movies(
        digital: Option<&str>,
        physical: Option<&str>,
    ) -> (FakeMovieMetadata, FakeMovieStore) {
        let metadata = FakeMovieMetadata::default();
        let store = FakeMovieStore::default();
        store
            .rows
            .lock()
            .expect("lock")
            .push(movie(None, digital.map(date), physical.map(date)));
        (metadata, store)
    }

    fn date(text: &str) -> AirDate {
        AirDate::parse(text).expect("date")
    }

    fn movie(
        release: Option<AirDate>,
        digital: Option<AirDate>,
        physical: Option<AirDate>,
    ) -> Movie {
        Movie {
            summary: MovieSummary {
                id: TmdbId::new(1).expect("id"),
                title: "M".to_owned(),
                release_date: release,
                poster_url: None,
            },
            digital_release: digital,
            physical_release: physical,
        }
    }

    #[test]
    fn movie_year_falls_back_to_the_earlier_release_year() {
        let cases = [
            (
                movie(Some(date("2021-03-01")), Some(date("2023-01-10")), None),
                Some(2021),
            ),
            (
                movie(None, Some(date("2023-01-10")), Some(date("2022-12-01"))),
                Some(2022),
            ),
            (movie(None, None, Some(date("2024-02-01"))), Some(2024)),
            (movie(None, None, None), None),
        ];
        for (movie, expected) in cases {
            assert_eq!(movie.year(), expected);
        }
    }

    #[test]
    fn movie_released_on_its_digital_release_day_not_before() {
        let (metadata, store) = stored_movies(Some("2024-06-01"), None);
        let movies = movies(&metadata, &store, clock);
        assert_eq!(statuses(&movies), [MovieStatus::NotReleased]);
        CLOCK.set(JUNE_1);
        assert_eq!(statuses(&movies), [MovieStatus::Released]);
    }

    #[test]
    fn movie_released_when_only_its_physical_date_has_passed() {
        let (metadata, store) = stored_movies(Some("2099-01-01"), Some("2024-06-01"));
        let movies = movies(&metadata, &store, clock);
        assert_eq!(statuses(&movies), [MovieStatus::NotReleased]);
        CLOCK.set(JUNE_1);
        assert_eq!(statuses(&movies), [MovieStatus::Released]);
    }

    #[test]
    fn movie_without_digital_or_physical_date_is_not_released() {
        let (metadata, store) = stored_movies(None, None);
        let movies = movies(&metadata, &store, fixed);
        assert_eq!(statuses(&movies), [MovieStatus::NotReleased]);
    }

    #[test]
    fn list_keeps_the_store_order() {
        let (metadata, store) = stored_movies(None, None);
        {
            let mut rows = store.rows.lock().expect("lock");
            rows[0].summary.id = TmdbId::new(2).expect("id");
            rows[0].summary.title = "Zulu".to_owned();
            let mut alpha = movie(None, Some(date("2024-05-01")), None);
            alpha.summary.title = "Alpha".to_owned();
            rows.push(alpha);
        }
        let movies = movies(&metadata, &store, fixed);
        let listed: Vec<_> = block_on(movies.list())
            .expect("list")
            .into_iter()
            .map(|(m, status)| (m.summary.id.get(), m.summary.title, status))
            .collect();
        assert_eq!(
            listed,
            [
                (2, "Zulu".to_owned(), MovieStatus::NotReleased),
                (1, "Alpha".to_owned(), MovieStatus::Released),
            ]
        );
    }

    #[test]
    fn searching_movies_trims_and_refuses_blank() {
        let metadata = FakeMovieMetadata {
            movies: vec![movie(None, None, None)],
            ..Default::default()
        };
        let movies = movies(&metadata, &FakeMovieStore::default(), fixed);
        let found = block_on(movies.search(" dune ")).expect("search");
        assert_eq!(*metadata.queries.lock().expect("lock"), ["dune"]);
        assert!(matches!(
            block_on(movies.search("  ")),
            Err(Error::EmptyQuery)
        ));
        assert_eq!(metadata.queries.lock().expect("lock").len(), 1);
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn subscribing_stores_the_movie_once() {
        let metadata = FakeMovieMetadata {
            movies: vec![movie(None, None, None)],
            ..Default::default()
        };
        let store = FakeMovieStore::default();
        let movies = movies(&metadata, &store, fixed);
        let id = TmdbId::new(1).expect("id");
        assert!(block_on(movies.subscribe(id)).expect("first"));
        assert!(!block_on(movies.subscribe(id)).expect("second"));
        assert_eq!(store.rows.lock().expect("lock").len(), 1);
    }

    #[test]
    fn subscribing_to_an_unknown_movie_fails_and_stores_nothing() {
        let store = FakeMovieStore::default();
        let movies = movies(&FakeMovieMetadata::default(), &store, fixed);
        let result = block_on(movies.subscribe(TmdbId::new(1).expect("id")));
        assert!(matches!(result, Err(Error::UnknownMovie)));
        assert!(store.rows.lock().expect("lock").is_empty());
    }

    #[test]
    fn subscribe_metadata_failure_stores_nothing() {
        let metadata = FakeMovieMetadata {
            failing: vec![TmdbId::new(1).expect("id")],
            ..Default::default()
        };
        let store = FakeMovieStore::default();
        let movies = movies(&metadata, &store, fixed);
        let result = block_on(movies.subscribe(TmdbId::new(1).expect("id")));
        assert!(matches!(result, Err(Error::Metadata)));
        assert!(store.rows.lock().expect("lock").is_empty());
    }

    #[test]
    fn subscribe_store_failure_is_returned() {
        let metadata = FakeMovieMetadata {
            movies: vec![movie(None, None, None)],
            ..Default::default()
        };
        let store = FakeMovieStore {
            fail_insert: true,
            ..Default::default()
        };
        let movies = movies(&metadata, &store, fixed);
        let result = block_on(movies.subscribe(TmdbId::new(1).expect("id")));
        assert!(matches!(result, Err(Error::Store)));
    }

    #[test]
    fn list_store_failure_is_returned() {
        let store = FakeMovieStore {
            fail_list: true,
            ..Default::default()
        };
        let movies = movies(&FakeMovieMetadata::default(), &store, fixed);
        assert!(matches!(block_on(movies.list()), Err(Error::Store)));
    }

    fn tmdb(id: u32) -> TmdbId {
        TmdbId::new(id).expect("id")
    }

    fn movie_with_id(id: u32, digital: Option<&str>, physical: Option<&str>) -> Movie {
        let mut m = movie(None, digital.map(date), physical.map(date));
        m.summary.id = tmdb(id);
        m
    }

    fn stored_ids(store: &FakeMovieStore, ids: &[u32]) {
        let mut rows = store.rows.lock().expect("lock");
        rows.extend(ids.iter().map(|&id| movie_with_id(id, None, None)));
    }

    #[test]
    fn refresh_turns_a_movie_released_once_tmdb_lists_its_date() {
        let (mut metadata, store) = stored_movies(None, None);
        metadata.movies = vec![movie(None, None, Some(date("2024-05-01")))];
        let movies = movies(&metadata, &store, fixed);
        assert_eq!(statuses(&movies), [MovieStatus::NotReleased]);
        block_on(movies.refresh()).expect("refresh");
        assert_eq!(statuses(&movies), [MovieStatus::Released]);
    }

    #[test]
    fn refresh_skips_failing_and_vanished_movies_and_reports_the_first_error() {
        let store = FakeMovieStore::default();
        stored_ids(&store, &[1, 2, 3]);
        let metadata = FakeMovieMetadata {
            movies: vec![movie_with_id(3, Some("2024-07-01"), None)],
            failing: vec![tmdb(1)],
            ..Default::default()
        };
        let movies = movies(&metadata, &store, fixed);
        assert!(matches!(block_on(movies.refresh()), Err(Error::Metadata)));
        assert_eq!(*store.updated.lock().expect("lock"), [tmdb(3)]);
        let rows = store.rows.lock().expect("lock");
        assert_eq!(rows[2].digital_release, Some(date("2024-07-01")));
        assert_eq!(
            *metadata.asked.lock().expect("lock"),
            [tmdb(1), tmdb(2), tmdb(3)]
        );
    }

    #[test]
    fn refresh_store_failure_stops_the_pass() {
        let store = FakeMovieStore {
            fail_update: true,
            ..Default::default()
        };
        stored_ids(&store, &[1, 2]);
        let metadata = FakeMovieMetadata {
            movies: vec![movie_with_id(1, None, None), movie_with_id(2, None, None)],
            ..Default::default()
        };
        let movies = movies(&metadata, &store, fixed);
        assert!(matches!(block_on(movies.refresh()), Err(Error::Store)));
        assert_eq!(*metadata.asked.lock().expect("lock"), [tmdb(1)]);
    }

    #[test]
    fn refresh_list_failure_is_returned() {
        let store = FakeMovieStore {
            fail_list: true,
            ..Default::default()
        };
        let metadata = FakeMovieMetadata::default();
        let movies = movies(&metadata, &store, fixed);
        assert!(matches!(block_on(movies.refresh()), Err(Error::Store)));
        assert!(metadata.asked.lock().expect("lock").is_empty());
    }

    #[test]
    fn list_clock_out_of_range_is_clock_error() {
        let movies = movies(
            &FakeMovieMetadata::default(),
            &FakeMovieStore::default(),
            out_of_range,
        );
        assert!(matches!(block_on(movies.list()), Err(Error::Clock)));
    }
}
