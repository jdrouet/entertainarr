//! Movies and the digital and physical release dates that decide when they are out.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use crate::downloads::{DownloadKey, record_failure, send_release};
use crate::imports::{completed, import_download};
use crate::watched::user_of;
use crate::{
    AirDate, AlbumDownloads, AlbumImports, AlbumStore, Download, Downloads, EpisodeImports, Error,
    Indexer, InfoHash, LastSearch, Library, LibraryPath, LostDownloads, Metadata, MovieName,
    MovieQuery, MusicMetadata, Pause, Principal, ReleaseRules, SearchOutcome, SentDownloadStore,
    ShowStore, Subscribed, TagReader, TmdbId, TorrentClient, WatchedStore,
};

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

/// What a People search lists: a Person with the titles of their best-known work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonSummary {
    pub id: TmdbId,
    pub name: String,
    pub profile_url: Option<String>,
    pub known_for: Vec<String>,
}

/// A Person with the Movies of their Credits, each id once, ascending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub id: TmdbId,
    pub name: String,
    pub profile_url: Option<String>,
    pub movies: Vec<TmdbId>,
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

/// Persistence port for Movie Subscriptions: a stored Movie is covered by a Subscription.
pub trait MovieStore: Send + Sync + 'static {
    /// Records a direct Subscription. `false`, nothing changed, if already directly subscribed.
    /// A Movie only a Person covers keeps its data and state and becomes directly subscribed.
    /// Atomic: of concurrent calls for one id, one returns `true`.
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
    /// Each Movie's last search, in no set order; never-searched Movies are absent.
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
    /// unclaimed. Of concurrent claims, exactly one wins. `false` for a claimed or unknown Movie or
    /// one in the Library. A won claim starts without an import error.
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
    /// records a `Failed` search at `at` and clears its import error. Any other claim is left as
    /// it was, and so is a Movie already in the Library. Then removes every Movie no Subscription
    /// covers any more that is not in the Library and has no sent download.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn release_movie_download(
        &self,
        id: TmdbId,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Ids of the Movies in the Library, in no set order.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn library_movies(&self) -> impl Future<Output = Result<Vec<TmdbId>, Error>> + Send;
    /// Puts the Movie in the Library and clears its import error, only if it is claimed under
    /// `hash` and not in the Library yet; `true` only then. Otherwise `false`, nothing changed.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn mark_movie_imported(
        &self,
        id: TmdbId,
        hash: &InfoHash,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Stores `error` on the Movie only if it is claimed under `hash` and not in the Library.
    /// Any other Movie is left as it was, with `Ok`.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn record_movie_import_failure(
        &self,
        id: TmdbId,
        hash: &InfoHash,
        error: &str,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// Persistence port for Person Subscriptions.
pub trait PersonStore: Send + Sync + 'static {
    /// In one transaction, stores the Person and records each of `movies` as covered by it.
    /// A Movie not stored yet is inserted without a direct Subscription; a stored one keeps
    /// its data and state. `false`, nothing changed, if the Person is stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn insert_person(
        &self,
        id: TmdbId,
        name: &str,
        profile_url: Option<&str>,
        movies: &[Movie],
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Each stored Person, ascending by id, with the ids of the Movies they cover, ascending.
    /// A Person covering no Movie is listed with an empty list.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn people(&self) -> impl Future<Output = Result<Vec<(TmdbId, Vec<TmdbId>)>, Error>> + Send;
    /// In one transaction, records each of `movies` as covered by the stored Person `id`, with the
    /// same rules as `insert_person`; a Movie this Person already covers is left as it was.
    /// `false`, nothing changed, if the Person is not stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written; nothing is stored then.
    fn cover_movies(
        &self,
        id: TmdbId,
        movies: &[Movie],
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Each stored Person's id and name, ordered by name, then id.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn subscribed_people(
        &self,
    ) -> impl Future<Output = Result<Vec<(TmdbId, String)>, Error>> + Send;
    /// In one transaction, removes the Person and every stored Movie no Subscription covers any
    /// more. A Movie stays if it is directly subscribed, covered by another Person, in the Library
    /// or has a sent download. No file is touched. `false`, nothing changed, if the Person is not
    /// stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written; nothing is changed then.
    fn delete_person(&self, id: TmdbId) -> impl Future<Output = Result<bool, Error>> + Send;
}

/// A Movie's state today: in the Library, else whether a digital or physical release date has
/// passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovieStatus {
    Released,
    NotReleased,
    /// In the Library; it is never searched again.
    InLibrary,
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

/// A Movie's status today: `InLibrary` wins over the release dates.
fn status_today(movie: &Movie, library: &[TmdbId], today: AirDate) -> MovieStatus {
    if library.contains(&movie.summary.id) {
        MovieStatus::InLibrary
    } else {
        MovieStatus::of(movie.digital_release, movie.physical_release, today)
    }
}

/// Searches for, subscribes to and refreshes Movies.
#[derive(Debug)]
pub struct Movies<M, S, I, C, P> {
    metadata: M,
    store: S,
    downloads: Arc<MovieDownloads<S, I, C>>,
    pause: P,
}

impl<M: Metadata, S: MovieStore, I: Indexer, C: TorrentClient, P: Pause> Movies<M, S, I, C, P> {
    pub fn new(metadata: M, store: S, downloads: Arc<MovieDownloads<S, I, C>>, pause: P) -> Self {
        Self {
            metadata,
            store,
            downloads,
            pause,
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

    /// Subscribes to a Movie. A new Subscription also starts the search of a released Movie; if
    /// that cannot start, the Subscription stands and a later pass retries.
    ///
    /// # Errors
    /// `UnknownMovie` if the source has no such Movie, or a metadata or store error; nothing is
    /// stored on error.
    pub async fn subscribe(
        &self,
        id: TmdbId,
    ) -> Result<
        Subscribed<impl Future<Output = Result<(), Error>> + Send + 'static + use<M, S, I, C, P>>,
        Error,
    > {
        let movie = self.metadata.movie(id).await?.ok_or(Error::UnknownMovie)?;
        if !self.store.insert_movie(&movie).await? {
            return Ok(Subscribed::Existing);
        }
        Ok(Subscribed::Created(
            self.downloads.search(id).await.ok().flatten(),
        ))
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
}

impl<M: Metadata, S: MovieStore + PersonStore, I: Indexer, C: TorrentClient, P: Pause + Clone>
    Movies<M, S, I, C, P>
{
    /// Searches the metadata source for People matching the trimmed query.
    ///
    /// # Errors
    /// `EmptyQuery` for a blank query, before the source is asked, or a metadata error.
    pub async fn search_people(&self, query: &str) -> Result<Vec<PersonSummary>, Error> {
        let query = query.trim();
        if query.is_empty() {
            return Err(Error::EmptyQuery);
        }
        self.metadata.search_people(query).await
    }

    /// Subscribes to a Person, storing the Movies of their Credits without a direct Subscription.
    /// Each Movie to search is searching on return. The task searches those still wanted at their
    /// turn, in ascending id order, pausing after each, and ends with any store or clock error.
    ///
    /// # Errors
    /// `UnknownPerson` if the source has no such Person, a metadata error on the Person or any
    /// Credit, or a store error; nothing is stored on error.
    pub async fn subscribe_person(
        &self,
        id: TmdbId,
    ) -> Result<
        Subscribed<impl Future<Output = Result<(), Error>> + Send + 'static + use<M, S, I, C, P>>,
        Error,
    > {
        let person = self
            .metadata
            .person(id)
            .await?
            .ok_or(Error::UnknownPerson)?;
        let credits: BTreeSet<TmdbId> = person.movies.iter().copied().collect();
        let mut movies = Vec::new();
        for credit in credits {
            if let Some(movie) = self.metadata.movie(credit).await? {
                movies.push(movie);
            }
        }
        if !self
            .store
            .insert_person(id, &person.name, person.profile_url.as_deref(), &movies)
            .await?
        {
            return Ok(Subscribed::Existing);
        }
        let downloads = Arc::clone(&self.downloads);
        let pause = self.pause.clone();
        let stored: Vec<TmdbId> = movies.iter().map(|m| m.summary.id).collect();
        let marked = async {
            let mut marked = Vec::new();
            for movie in stored {
                match downloads.mark(movie).await {
                    Ok(Some((searching, _))) => marked.push(searching),
                    Ok(None) | Err(Error::UnknownMovie) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(marked)
        }
        .await;
        Ok(Subscribed::Created(Some(async move {
            for searching in marked? {
                match downloads.wanted(searching.id).await {
                    Ok(Some(movie)) => {
                        downloads.send(&movie).await?;
                        drop(searching);
                        pause.pause().await;
                    }
                    Ok(None) | Err(Error::UnknownMovie) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })))
    }

    /// Each subscribed Person's id and name, ordered by name, then id.
    ///
    /// # Errors
    /// A store error.
    pub async fn subscribed_people(&self) -> Result<Vec<(TmdbId, String)>, Error> {
        self.store.subscribed_people().await
    }

    /// Unsubscribes from a Person, deleting it and the Movies no other Subscription covers, unless
    /// In Library or with a sent download (ADR-0011). No file is deleted.
    ///
    /// # Errors
    /// `UnknownPerson` if not subscribed, or a store error.
    pub async fn unsubscribe_person(&self, id: TmdbId) -> Result<(), Error> {
        if self.store.delete_person(id).await? {
            Ok(())
        } else {
            Err(Error::UnknownPerson)
        }
    }

    /// Adds the Movies of each subscribed Person's new Credits, without starting a search; the
    /// periodic search picks up the Released ones. A Person or Credit the source fails on or no
    /// longer has is skipped.
    ///
    /// # Errors
    /// A store error at once, else the first metadata error after every Person was tried.
    pub async fn refresh_people(&self) -> Result<(), Error> {
        let mut failure = None;
        for (id, covered) in self.store.people().await? {
            let person = match self.metadata.person(id).await {
                Ok(Some(person)) => person,
                Ok(None) => continue,
                Err(error) => {
                    failure.get_or_insert(error);
                    continue;
                }
            };
            let credits: BTreeSet<TmdbId> = person.movies.iter().copied().collect();
            let mut found = Vec::new();
            for credit in credits.iter().filter(|c| !covered.contains(c)) {
                match self.metadata.movie(*credit).await {
                    Ok(Some(movie)) => found.push(movie),
                    Ok(None) => {}
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            if !found.is_empty() {
                self.store.cover_movies(id, &found).await?;
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Runs the Movie refresh then the People refresh, the second even if the first failed, and
    /// returns their errors in that order.
    pub async fn refresh_all(&self) -> Vec<Error> {
        let mut errors: Vec<_> = self.refresh().await.err().into_iter().collect();
        errors.extend(self.refresh_people().await.err());
        errors
    }
}

/// Runs the Episode pass, the Movie pass, then the Album pass, each even if an earlier one failed,
/// and returns their errors in that order.
pub async fn search_wanted<S, T, U, I, C, P>(
    downloads: &Arc<Downloads<S, I, C>>,
    movie_downloads: &Arc<MovieDownloads<T, I, C>>,
    album_downloads: &AlbumDownloads<U, I, C>,
    pause: &P,
) -> Vec<Error>
where
    S: ShowStore,
    T: MovieStore,
    U: AlbumStore,
    I: Indexer,
    C: TorrentClient,
    P: Pause,
{
    let mut errors = Vec::new();
    errors.extend(downloads.search_wanted(pause).await.err());
    errors.extend(movie_downloads.search_wanted(pause).await.err());
    errors.extend(album_downloads.search_wanted(pause).await.err());
    errors
}

/// Runs the lost download pass, then the Episode, Movie and Album import passes, each even if
/// an earlier one failed, and returns their errors in that order.
pub async fn follow_downloads<D, S, T, U, C, L, R, M>(
    lost: &LostDownloads<D, C>,
    imports: &EpisodeImports<S, C, L>,
    movie_imports: &MovieImports<T, C, L>,
    album_imports: &AlbumImports<U, C, L, R, M>,
) -> Vec<Error>
where
    D: SentDownloadStore,
    S: ShowStore,
    T: MovieStore,
    U: AlbumStore,
    C: TorrentClient,
    L: Library,
    R: TagReader,
    M: MusicMetadata,
{
    let mut errors = Vec::new();
    errors.extend(lost.run().await.err());
    errors.extend(imports.run().await.err());
    errors.extend(movie_imports.run().await.err());
    errors.extend(album_imports.run().await.err());
    errors
}

/// Finds and sends Releases for Wanted Movies.
#[derive(Debug)]
pub struct MovieDownloads<S, I, C> {
    store: S,
    indexer: I,
    client: C,
    rules: ReleaseRules,
    now: fn() -> i64,
    searching: Mutex<BTreeSet<TmdbId>>,
}

/// Clears a Movie's searching mark when dropped, even before its task is polled.
struct Searching<S, I, C> {
    downloads: Arc<MovieDownloads<S, I, C>>,
    id: TmdbId,
}

impl<S, I, C> Drop for Searching<S, I, C> {
    fn drop(&mut self) {
        self.downloads
            .searching
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

#[derive(Clone, Copy)]
struct MovieKey(TmdbId);

impl<S: MovieStore> DownloadKey<S> for MovieKey {
    fn record(
        self,
        store: &S,
        search: &LastSearch,
    ) -> impl Future<Output = Result<(), Error>> + Send {
        store.record_movie_search(self.0, search)
    }

    fn claim(
        self,
        store: &S,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send {
        store.claim_movie_download(self.0, hash, at)
    }

    fn release(
        self,
        store: &S,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send {
        store.release_movie_download(self.0, hash, at)
    }
}

impl<S: MovieStore, I: Indexer, C: TorrentClient> MovieDownloads<S, I, C> {
    /// `now` supplies the unix time in seconds.
    #[must_use]
    pub fn new(store: S, indexer: I, client: C, rules: ReleaseRules, now: fn() -> i64) -> Self {
        Self {
            store,
            indexer,
            client,
            rules,
            now,
            searching: Mutex::default(),
        }
    }

    /// Marks the Movie as searching and returns the task that searches for it and sends the
    /// chosen Release. The caller runs it, and the task ends with the store error that stopped
    /// it, if any. `None` if the Movie is not released, is in the Library, has a sent Release,
    /// or is already being searched.
    ///
    /// # Errors
    /// `UnknownMovie` if not subscribed, `Clock` if the clock is out of range, or a store error.
    pub async fn search(
        self: &Arc<Self>,
        id: TmdbId,
    ) -> Result<
        Option<impl Future<Output = Result<(), Error>> + Send + 'static + use<S, I, C>>,
        Error,
    > {
        Ok(self.mark(id).await?.map(|(searching, movie)| async move {
            searching.downloads.send(&movie).await.map(|_| ())
        }))
    }

    /// Searches each subscribed Wanted Movie (released, not in the Library, no sent Release,
    /// `NotFound` and `Failed` retried), awaiting `pause` after each. Skips a Movie already being
    /// searched or unsubscribed during the pass. An indexer failure is recorded as `Failed`.
    ///
    /// # Errors
    /// A store error, or `Clock` if the clock is out of range.
    pub async fn search_wanted<P: Pause>(self: &Arc<Self>, pause: &P) -> Result<(), Error> {
        for movie in self.store.list_movies().await? {
            match self.mark(movie.summary.id).await {
                Ok(Some((searching, movie))) => {
                    // Each Movie is searched on its own: no batch stop when the ports degrade.
                    searching.downloads.send(&movie).await?;
                    pause.pause().await;
                }
                Ok(None) | Err(Error::UnknownMovie) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// The subscribed Movies in store order, each with its status today (in the Library, else
    /// released or not) and, if Released, its download state. Progress comes live from the
    /// torrent client, `None` if it fails.
    ///
    /// # Errors
    /// `Clock` if the clock is out of range, or a store error.
    pub async fn movies(&self) -> Result<Vec<(Movie, MovieStatus, Option<Download>)>, Error> {
        let movies = self.store.list_movies().await?;
        let today = AirDate::from_unix_secs((self.now)()).ok_or(Error::Clock)?;
        // Snapshot before reading the store: a run stores its result before unmarking.
        let running = self
            .searching
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let searches = self.store.movie_searches().await?;
        let in_library = self.store.library_movies().await?;
        let mut rows = Vec::new();
        for movie in movies {
            let id = movie.summary.id;
            let status = status_today(&movie, &in_library, today);
            let last = searches
                .iter()
                .find(|(m, _)| *m == id)
                .map(|(_, last)| last);
            let (download, hash) = match (status, last) {
                (MovieStatus::Released, _) if running.contains(&id) => {
                    (Some(Download::Searching), None)
                }
                (MovieStatus::Released, Some(last)) => match &last.outcome {
                    SearchOutcome::Sent(hash) => match &last.import_error {
                        Some(error) => (
                            Some(Download::ImportFailed {
                                error: error.clone(),
                            }),
                            None,
                        ),
                        None => (None, Some(hash)),
                    },
                    SearchOutcome::Failed => (
                        Some(Download::Failed {
                            searched_at: last.at,
                        }),
                        None,
                    ),
                    SearchOutcome::NotFound => (
                        Some(Download::NotFound {
                            searched_at: last.at,
                        }),
                        None,
                    ),
                },
                _ => (None, None),
            };
            rows.push((movie, status, download, hash));
        }
        let sent: Vec<InfoHash> = rows.iter().filter_map(|r| r.3.cloned()).collect();
        let progress = if sent.is_empty() {
            Vec::new()
        } else {
            self.client.progress(&sent).await.unwrap_or_default()
        };
        Ok(rows
            .into_iter()
            .map(|(movie, status, download, hash)| {
                let download = hash.map_or(download, |hash| {
                    Some(Download::Downloading {
                        progress: progress.iter().find(|(h, _)| h == hash).map(|(_, p)| *p),
                    })
                });
                (movie, status, download)
            })
            .collect())
    }

    /// The stored Movie if a search would cover it, whether or not one is running.
    async fn wanted(&self, id: TmdbId) -> Result<Option<Movie>, Error> {
        let movie = self
            .store
            .list_movies()
            .await?
            .into_iter()
            .find(|m| m.summary.id == id)
            .ok_or(Error::UnknownMovie)?;
        let today = AirDate::from_unix_secs((self.now)()).ok_or(Error::Clock)?;
        let searches = self.store.movie_searches().await?;
        let sent = searches
            .iter()
            .any(|(m, last)| *m == id && matches!(last.outcome, SearchOutcome::Sent(_)));
        let status = status_today(&movie, &self.store.library_movies().await?, today);
        Ok((status == MovieStatus::Released && !sent).then_some(movie))
    }

    async fn mark(
        self: &Arc<Self>,
        id: TmdbId,
    ) -> Result<Option<(Searching<S, I, C>, Movie)>, Error> {
        let Some(movie) = self.wanted(id).await? else {
            return Ok(None);
        };
        if !self
            .searching
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id)
        {
            return Ok(None);
        }
        let searching = Searching {
            downloads: Arc::clone(self),
            id,
        };
        Ok(Some((searching, movie)))
    }

    /// Returns whether the ports are still usable.
    async fn send(&self, movie: &Movie) -> Result<bool, Error> {
        let id = movie.summary.id;
        let key = MovieKey(id);
        let releases;
        let ranked = match (MovieName::new(movie), movie.year()) {
            (Some(name), Some(year)) => {
                let query = MovieQuery {
                    movie: id,
                    title: &movie.summary.title,
                    year,
                };
                let Ok(found) = self.indexer.search_movie(&query).await else {
                    return record_failure(&self.store, self.now, key)
                        .await
                        .map(|()| false);
                };
                releases = found;
                self.rules.rank_movie(&name, &releases)
            }
            _ => Vec::new(),
        };
        send_release(
            &self.store,
            &self.indexer,
            &self.client,
            self.now,
            key,
            &ranked,
        )
        .await
    }
}

/// A Movie as one signed-in person sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieView {
    pub movie: Movie,
    pub status: MovieStatus,
    pub download: Option<Download>,
    pub watched: bool,
}

/// Marks Movies as Watched for each User.
#[derive(Debug)]
pub struct MovieWatching<S, W, I, C> {
    store: S,
    marks: W,
    downloads: Arc<MovieDownloads<S, I, C>>,
    now: fn() -> i64,
}

impl<S: MovieStore, W: WatchedStore, I: Indexer, C: TorrentClient> MovieWatching<S, W, I, C> {
    /// `now` supplies the unix time in seconds.
    #[must_use]
    pub fn new(
        store: S,
        marks: W,
        downloads: Arc<MovieDownloads<S, I, C>>,
        now: fn() -> i64,
    ) -> Self {
        Self {
            store,
            marks,
            downloads,
            now,
        }
    }

    /// The Movies as `by` sees them. The Admin has no marks, so no row is watched.
    ///
    /// # Errors
    /// Whatever [`MovieDownloads::movies`] returns, or a store error.
    pub async fn movies(&self, by: &Principal) -> Result<Vec<MovieView>, Error> {
        let user = user_of(by).ok();
        let rows = self.downloads.movies().await?;
        let marked = match user {
            Some(user) => self.marks.watched_movies(user).await?,
            None => Vec::new(),
        };
        Ok(rows
            .into_iter()
            .map(|(movie, status, download)| MovieView {
                watched: marked.contains(&movie.summary.id),
                movie,
                status,
                download,
            })
            .collect())
    }

    /// Marks one Movie as Watched. The mark outlives the Subscription.
    ///
    /// # Errors
    /// `NotAUser` for the Admin, `UnknownMovie`, `NotMarkable`, `Clock`, or a store error.
    pub async fn mark(&self, by: &Principal, id: TmdbId) -> Result<(), Error> {
        let user = user_of(by)?;
        let now = (self.now)();
        let movies = self.store.list_movies().await?;
        let movie = movies
            .iter()
            .find(|m| m.summary.id == id)
            .ok_or(Error::UnknownMovie)?;
        let today = AirDate::from_unix_secs(now).ok_or(Error::Clock)?;
        let library = self.store.library_movies().await?;
        if status_today(movie, &library, today) == MovieStatus::NotReleased {
            return Err(Error::NotMarkable);
        }
        self.marks.mark_movie_watched(user, id).await
    }

    /// Removes the User's mark on one Movie. A stored but unmarked Movie is `Ok`.
    ///
    /// # Errors
    /// `NotAUser` for the Admin, `UnknownMovie`, or a store error.
    pub async fn unmark(&self, by: &Principal, id: TmdbId) -> Result<(), Error> {
        let user = user_of(by)?;
        let movies = self.store.list_movies().await?;
        if !movies.iter().any(|m| m.summary.id == id) {
            return Err(Error::UnknownMovie);
        }
        self.marks.unmark_movie_watched(user, id).await
    }
}

/// Copies the main video of each completed Movie download into the Library.
#[derive(Debug)]
pub struct MovieImports<S, C, L> {
    store: S,
    client: C,
    library: L,
}

impl<S: MovieStore, C: TorrentClient, L: Library> MovieImports<S, C, L> {
    #[must_use]
    pub fn new(store: S, client: C, library: L) -> Self {
        Self {
            store,
            client,
            library,
        }
    }

    /// One pass over the Movies with a sent download that are not in the Library. An import that
    /// fails keeps the Movie claimed with its error, and the next pass tries it again.
    ///
    /// # Errors
    /// Returns an error if the store or the torrent client's progress call fails.
    pub async fn run(&self) -> Result<(), Error> {
        let movies = self.store.list_movies().await?;
        let searches = self.store.movie_searches().await?;
        let in_library = self.store.library_movies().await?;
        let candidates: Vec<(Movie, InfoHash)> = movies
            .into_iter()
            .filter(|movie| !in_library.contains(&movie.summary.id))
            .filter_map(|movie| {
                let hash = searches.iter().find_map(|(id, last)| match &last.outcome {
                    SearchOutcome::Sent(hash) if *id == movie.summary.id => Some(hash.clone()),
                    _ => None,
                })?;
                Some((movie, hash))
            })
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        let hashes: Vec<_> = candidates.iter().map(|(_, hash)| hash.clone()).collect();
        let progress = self.client.progress(&hashes).await?;
        for (movie, hash) in &candidates {
            if !completed(&progress, hash) {
                continue;
            }
            let id = movie.summary.id;
            let destination = LibraryPath::movie(movie);
            match import_download(&self.client, &self.library, hash, &destination).await {
                Ok(()) => {
                    self.store.mark_movie_imported(id, hash).await?;
                }
                Err(stored) => {
                    self.store
                        .record_movie_import_failure(id, hash, &stored)
                        .await?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::downloads::NoPause;
    use crate::fakes::{FakeAlbumStore, FakeTagReader, FakeWatched, admin, alice, bob};
    use crate::{
        Album, AlbumRules, Artist, ArtistSummary, DownloadedFile, MusicBrainzId, Show, ShowSummary,
        block_on,
    };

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
        people: Vec<PersonSummary>,
        persons: Vec<Person>,
        people_queries: Arc<Mutex<Vec<String>>>,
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
        async fn search_people(&self, query: &str) -> Result<Vec<PersonSummary>, Error> {
            self.people_queries
                .lock()
                .expect("lock")
                .push(query.to_owned());
            Ok(self.people.clone())
        }
        async fn person(&self, id: TmdbId) -> Result<Option<Person>, Error> {
            if self.failing.contains(&id) {
                return Err(Error::Metadata);
            }
            Ok(self.persons.iter().find(|p| p.id == id).cloned())
        }
    }

    #[derive(Clone, Default)]
    #[expect(
        clippy::struct_excessive_bools,
        reason = "independent failure switches of a fake"
    )]
    struct FakeMovieStore {
        rows: Arc<Mutex<Vec<Movie>>>,
        fail_insert: bool,
        fail_list: bool,
        fail_update: bool,
        updated: Arc<Mutex<Vec<TmdbId>>>,
        searches: Arc<Mutex<Vec<(TmdbId, LastSearch)>>>,
        fail_searches: bool,
        fail_writes: bool,
        library: Arc<Mutex<Vec<TmdbId>>>,
        fail_library: bool,
        people: Arc<Mutex<Vec<Person>>>,
    }

    impl FakeMovieStore {
        fn stored(&self, id: TmdbId) -> bool {
            self.rows
                .lock()
                .expect("lock")
                .iter()
                .any(|m| m.summary.id == id)
        }
    }

    type Searches = Vec<(TmdbId, LastSearch)>;

    fn sent(searches: &Searches, id: TmdbId) -> Option<&InfoHash> {
        searches.iter().find_map(|(m, last)| match &last.outcome {
            SearchOutcome::Sent(hash) if *m == id => Some(hash),
            _ => None,
        })
    }

    fn set(searches: &mut Searches, id: TmdbId, search: LastSearch) {
        searches.retain(|(m, _)| *m != id);
        searches.push((id, search));
    }

    fn outcome(at: i64, outcome: SearchOutcome) -> LastSearch {
        LastSearch {
            at,
            outcome,
            import_error: None,
        }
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
            if self.fail_searches {
                return Err(Error::Store);
            }
            Ok(self.searches.lock().expect("lock").clone())
        }
        async fn record_movie_search(&self, id: TmdbId, search: &LastSearch) -> Result<(), Error> {
            if self.fail_writes || matches!(search.outcome, SearchOutcome::Sent(_)) {
                return Err(Error::Store);
            }
            let stored = self.stored(id);
            let mut searches = self.searches.lock().expect("lock");
            if stored && sent(&searches, id).is_none() {
                set(&mut searches, id, search.clone());
            }
            Ok(())
        }
        async fn claim_movie_download(
            &self,
            id: TmdbId,
            hash: &InfoHash,
            at: i64,
        ) -> Result<bool, Error> {
            if self.fail_writes {
                return Err(Error::Store);
            }
            let stored = self.stored(id);
            let in_library = self.library.lock().expect("lock").contains(&id);
            let mut searches = self.searches.lock().expect("lock");
            if !stored || in_library || sent(&searches, id).is_some() {
                return Ok(false);
            }
            set(
                &mut searches,
                id,
                outcome(at, SearchOutcome::Sent(hash.clone())),
            );
            Ok(true)
        }
        async fn release_movie_download(
            &self,
            id: TmdbId,
            hash: &InfoHash,
            at: i64,
        ) -> Result<(), Error> {
            let in_library = self.library.lock().expect("lock").contains(&id);
            let mut searches = self.searches.lock().expect("lock");
            if sent(&searches, id) == Some(hash) && !in_library {
                set(&mut searches, id, outcome(at, SearchOutcome::Failed));
            }
            Ok(())
        }
        async fn library_movies(&self) -> Result<Vec<TmdbId>, Error> {
            if self.fail_library {
                return Err(Error::Store);
            }
            Ok(self.library.lock().expect("lock").clone())
        }
        async fn mark_movie_imported(&self, id: TmdbId, hash: &InfoHash) -> Result<bool, Error> {
            if self.fail_writes {
                return Err(Error::Store);
            }
            let mut library = self.library.lock().expect("lock");
            let mut searches = self.searches.lock().expect("lock");
            if sent(&searches, id) != Some(hash) || library.contains(&id) {
                return Ok(false);
            }
            library.push(id);
            if let Some((_, last)) = searches.iter_mut().find(|(m, _)| *m == id) {
                last.import_error = None;
            }
            Ok(true)
        }
        async fn record_movie_import_failure(
            &self,
            id: TmdbId,
            hash: &InfoHash,
            error: &str,
        ) -> Result<(), Error> {
            if self.fail_writes {
                return Err(Error::Store);
            }
            let in_library = self.library.lock().expect("lock").contains(&id);
            let mut searches = self.searches.lock().expect("lock");
            if sent(&searches, id) == Some(hash)
                && !in_library
                && let Some((_, last)) = searches.iter_mut().find(|(m, _)| *m == id)
            {
                last.import_error = Some(error.to_owned());
            }
            Ok(())
        }
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl PersonStore for FakeMovieStore {
        async fn insert_person(
            &self,
            id: TmdbId,
            name: &str,
            profile_url: Option<&str>,
            movies: &[Movie],
        ) -> Result<bool, Error> {
            if self.fail_writes {
                return Err(Error::Store);
            }
            let mut people = self.people.lock().expect("lock");
            if people.iter().any(|p| p.id == id) {
                return Ok(false);
            }
            people.push(Person {
                id,
                name: name.to_owned(),
                profile_url: profile_url.map(str::to_owned),
                movies: movies.iter().map(|m| m.summary.id).collect(),
            });
            let mut rows = self.rows.lock().expect("lock");
            for movie in movies {
                if !rows.iter().any(|m| m.summary.id == movie.summary.id) {
                    rows.push(movie.clone());
                }
            }
            Ok(true)
        }
        async fn people(&self) -> Result<Vec<(TmdbId, Vec<TmdbId>)>, Error> {
            if self.fail_list {
                return Err(Error::Store);
            }
            let mut found: Vec<_> = self
                .people
                .lock()
                .expect("lock")
                .iter()
                .map(|p| {
                    let mut movies = p.movies.clone();
                    movies.sort();
                    movies.dedup();
                    (p.id, movies)
                })
                .collect();
            found.sort_by_key(|(id, _)| *id);
            Ok(found)
        }
        async fn cover_movies(&self, id: TmdbId, movies: &[Movie]) -> Result<bool, Error> {
            if self.fail_writes {
                return Err(Error::Store);
            }
            let mut people = self.people.lock().expect("lock");
            let Some(person) = people.iter_mut().find(|p| p.id == id) else {
                return Ok(false);
            };
            let mut rows = self.rows.lock().expect("lock");
            for movie in movies {
                let movie_id = movie.summary.id;
                if !rows.iter().any(|m| m.summary.id == movie_id) {
                    rows.push(movie.clone());
                }
                if !person.movies.contains(&movie_id) {
                    person.movies.push(movie_id);
                }
            }
            Ok(true)
        }
        async fn subscribed_people(&self) -> Result<Vec<(TmdbId, String)>, Error> {
            if self.fail_list {
                return Err(Error::Store);
            }
            let mut found: Vec<_> = self
                .people
                .lock()
                .expect("lock")
                .iter()
                .map(|p| (p.id, p.name.clone()))
                .collect();
            found.sort_by(|a, b| (&a.1, a.0).cmp(&(&b.1, b.0)));
            Ok(found)
        }
        async fn delete_person(&self, id: TmdbId) -> Result<bool, Error> {
            if self.fail_writes {
                return Err(Error::Store);
            }
            let mut people = self.people.lock().expect("lock");
            let before = people.len();
            people.retain(|p| p.id != id);
            Ok(people.len() < before)
        }
    }

    type TestMovies = Movies<FakeMovieMetadata, FakeMovieStore, FakeIndexer, FakeClient, NoPause>;

    fn movies_on(metadata: &FakeMovieMetadata, rig: &Rig) -> TestMovies {
        Movies::new(
            metadata.clone(),
            rig.store.clone(),
            Arc::clone(&rig.downloads),
            NoPause,
        )
    }

    fn movies(metadata: &FakeMovieMetadata, store: &FakeMovieStore) -> TestMovies {
        movies_on(metadata, &rig_with(Vec::new(), store.clone(), fixed))
    }

    fn statuses(rig: &Rig) -> Vec<MovieStatus> {
        block_on(rig.downloads.movies())
            .expect("movies")
            .into_iter()
            .map(|(_, status, _)| status)
            .collect()
    }

    fn listed(rig: &Rig) -> Vec<(u32, Option<Download>)> {
        block_on(rig.downloads.movies())
            .expect("movies")
            .into_iter()
            .map(|(m, _, download)| (m.summary.id.get(), download))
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
        let (_, store) = stored_movies(Some("2024-06-01"), None);
        let rig = rig_with(Vec::new(), store, clock);
        assert_eq!(statuses(&rig), [MovieStatus::NotReleased]);
        CLOCK.set(JUNE_1);
        assert_eq!(statuses(&rig), [MovieStatus::Released]);
    }

    #[test]
    fn movie_released_when_only_its_physical_date_has_passed() {
        let (_, store) = stored_movies(Some("2099-01-01"), Some("2024-06-01"));
        let rig = rig_with(Vec::new(), store, clock);
        assert_eq!(statuses(&rig), [MovieStatus::NotReleased]);
        CLOCK.set(JUNE_1);
        assert_eq!(statuses(&rig), [MovieStatus::Released]);
    }

    #[test]
    fn movie_without_digital_or_physical_date_is_not_released() {
        let (_, store) = stored_movies(None, None);
        let rig = rig_with(Vec::new(), store, fixed);
        assert_eq!(statuses(&rig), [MovieStatus::NotReleased]);
    }

    #[test]
    fn searching_movies_trims_and_refuses_blank() {
        let metadata = FakeMovieMetadata {
            movies: vec![movie(None, None, None)],
            ..Default::default()
        };
        let movies = movies(&metadata, &FakeMovieStore::default());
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
        let rig = rig_with(Vec::new(), FakeMovieStore::default(), fixed);
        let movies = movies_on(&metadata, &rig);
        let id = TmdbId::new(1).expect("id");
        assert!(matches!(
            block_on(movies.subscribe(id)),
            Ok(Subscribed::Created(None))
        ));
        assert!(matches!(
            block_on(movies.subscribe(id)),
            Ok(Subscribed::Existing)
        ));
        assert_eq!(rig.store.rows.lock().expect("lock").len(), 1);
        assert_eq!(queries(&rig), Vec::new());
    }

    #[test]
    fn subscribing_to_a_released_movie_returns_its_search() {
        let rig = rig_with(Vec::new(), FakeMovieStore::default(), fixed);
        one_offer(&rig);
        let metadata = FakeMovieMetadata {
            movies: vec![stub(1)],
            ..Default::default()
        };
        let movies = movies_on(&metadata, &rig);
        let Ok(Subscribed::Created(Some(task))) = block_on(movies.subscribe(tmdb(1))) else {
            unreachable!("subscribing started a search");
        };
        block_on(task).expect("run");
        assert_eq!(added(&rig), [hash(1)]);
        assert!(matches!(
            block_on(movies.subscribe(tmdb(1))),
            Ok(Subscribed::Existing)
        ));
        assert_eq!(queries(&rig).len(), 1);
    }

    #[test]
    fn subscribe_stands_when_its_search_cannot_start() {
        let store = FakeMovieStore {
            fail_searches: true,
            ..Default::default()
        };
        let rig = rig_with(Vec::new(), store, fixed);
        let metadata = FakeMovieMetadata {
            movies: vec![stub(1)],
            ..Default::default()
        };
        let result = block_on(movies_on(&metadata, &rig).subscribe(tmdb(1)));
        assert!(matches!(result, Ok(Subscribed::Created(None))));
        assert!(rig.store.stored(tmdb(1)));
    }

    #[test]
    fn subscribing_to_an_unknown_movie_fails_and_stores_nothing() {
        let store = FakeMovieStore::default();
        let movies = movies(&FakeMovieMetadata::default(), &store);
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
        let movies = movies(&metadata, &store);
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
        let movies = movies(&metadata, &store);
        let result = block_on(movies.subscribe(TmdbId::new(1).expect("id")));
        assert!(matches!(result, Err(Error::Store)));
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
        let movies = movies(&metadata, &store);
        let rig = rig_with(Vec::new(), store, fixed);
        assert_eq!(statuses(&rig), [MovieStatus::NotReleased]);
        block_on(movies.refresh()).expect("refresh");
        assert_eq!(statuses(&rig), [MovieStatus::Released]);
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
        let movies = movies(&metadata, &store);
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
        let movies = movies(&metadata, &store);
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
        let movies = movies(&metadata, &store);
        assert!(matches!(block_on(movies.refresh()), Err(Error::Store)));
        assert!(metadata.asked.lock().expect("lock").is_empty());
    }

    use crate::fakes::{FakeClient, FakeIndexer, FakeLibrary, FakeSentDownloads, FakeStore, hash};
    use crate::{AddError, DownloadLink, Release};

    struct Rig {
        store: FakeMovieStore,
        indexer: FakeIndexer,
        client: FakeClient,
        downloads: Arc<MovieDownloads<FakeMovieStore, FakeIndexer, FakeClient>>,
    }

    fn rig_with(movies: Vec<Movie>, store: FakeMovieStore, now: fn() -> i64) -> Rig {
        rig_using(movies, store, FakeIndexer::default(), now)
    }

    fn rig_using(
        movies: Vec<Movie>,
        store: FakeMovieStore,
        indexer: FakeIndexer,
        now: fn() -> i64,
    ) -> Rig {
        store.rows.lock().expect("lock").extend(movies);
        let client = FakeClient::default();
        let downloads = Arc::new(MovieDownloads::new(
            store.clone(),
            indexer.clone(),
            client.clone(),
            ReleaseRules::default(),
            now,
        ));
        Rig {
            store,
            indexer,
            client,
            downloads,
        }
    }

    fn rig() -> Rig {
        rig_with(vec![stub(1)], FakeMovieStore::default(), fixed)
    }

    fn stub(id: u32) -> Movie {
        let mut m = movie_with_id(id, Some("2021-06-01"), None);
        m.summary.title = "Stub Movie".to_owned();
        m.summary.release_date = Some(date("2021-03-01"));
        m
    }

    fn offer(title: &str, link: u32, size: u64, seeders: u32) -> Release {
        Release {
            title: title.to_owned(),
            size,
            seeders,
            link: DownloadLink::new(link.to_string()),
        }
    }

    fn offers(rig: &Rig, releases: Vec<Release>) {
        *rig.indexer.movie_results.lock().expect("lock") = releases;
    }

    fn search(
        rig: &Rig,
        id: u32,
    ) -> Result<Option<impl Future<Output = Result<(), Error>>>, Error> {
        block_on(rig.downloads.search(tmdb(id)))
    }

    fn run(rig: &Rig, id: u32) -> bool {
        let task = search(rig, id).expect("search");
        task.is_some_and(|task| {
            block_on(task).expect("run");
            true
        })
    }

    fn last(rig: &Rig, id: u32) -> Option<LastSearch> {
        let searches = block_on(rig.store.movie_searches()).expect("searches");
        searches
            .into_iter()
            .find_map(|(m, last)| (m == tmdb(id)).then_some(last))
    }

    fn added(rig: &Rig) -> Vec<InfoHash> {
        let adds = rig.client.adds.lock().expect("lock");
        adds.iter().map(|t| t.hash.clone()).collect()
    }

    fn queries(rig: &Rig) -> Vec<(TmdbId, String, u16)> {
        rig.indexer.movie_queries.lock().expect("lock").clone()
    }

    fn at_june_1(kind: SearchOutcome) -> LastSearch {
        outcome(JUNE_1, kind)
    }

    const GIB: u64 = 1 << 30;

    #[test]
    fn released_movie_search_sends_the_best_release() {
        let rig = rig();
        offers(
            &rig,
            vec![
                offer("Stub.Movie.2021.720p", 1, GIB, 50),
                offer("Stub.Movie.2021.1080p", 2, 3 * GIB, 99),
                offer("Stub.Movie.2021.1080p", 3, GIB, 5),
            ],
        );
        assert!(run(&rig, 1));
        assert_eq!(added(&rig), [hash(3)]);
        assert_eq!(last(&rig, 1), Some(at_june_1(SearchOutcome::Sent(hash(3)))));
    }

    #[test]
    fn a_movie_in_the_library_is_never_searched() {
        let store = FakeMovieStore::default();
        store.library.lock().expect("lock").push(tmdb(1));
        let rig = rig_with(vec![stub(1), stub(2)], store, fixed);
        offers(&rig, vec![offer("Stub.Movie.2021.1080p", 1, GIB, 50)]);
        assert!(search(&rig, 1).expect("search").is_none());
        pass(&rig, &pause(&rig)).expect("pass");
        assert_eq!(queried(&rig), [tmdb(2)]);
        assert_eq!(last(&rig, 1), None);
    }

    #[test]
    fn a_library_read_failure_stops_a_movie_search() {
        let store = FakeMovieStore {
            fail_library: true,
            ..Default::default()
        };
        let rig = rig_with(vec![stub(1)], store, fixed);
        assert!(matches!(search(&rig, 1), Err(Error::Store)));
        assert!(matches!(pass(&rig, &pause(&rig)), Err(Error::Store)));
        assert_eq!(queried(&rig), [] as [TmdbId; 0]);
    }

    #[test]
    fn movie_search_queries_title_and_year() {
        let mut decoy = stub(1);
        decoy.summary.title = "Decoy".to_owned();
        decoy.summary.release_date = Some(date("2019-01-01"));
        let rig = rig_with(vec![decoy, stub(2)], FakeMovieStore::default(), fixed);
        assert!(run(&rig, 2));
        assert_eq!(queries(&rig), [(tmdb(2), "Stub Movie".to_owned(), 2021)]);
    }

    #[test]
    fn movie_without_tmdb_year_matches_its_digital_year() {
        let mut m = movie_with_id(1, Some("2024-02-01"), Some("2025-01-01"));
        m.summary.title = "Stub Movie".to_owned();
        let rig = rig_with(vec![m], FakeMovieStore::default(), fixed);
        offers(
            &rig,
            vec![
                offer("Stub.Movie.2025.1080p", 1, GIB, 90),
                offer("Stub.Movie.2024.1080p", 2, GIB, 5),
            ],
        );
        assert!(run(&rig, 1));
        assert_eq!(queries(&rig)[0].2, 2024);
        assert_eq!(added(&rig), [hash(2)]);
    }

    #[test]
    fn unreleased_movie_search_starts_nothing() {
        let mut m = stub(1);
        m.digital_release = Some(date("2099-01-01"));
        let rig = rig_with(vec![m], FakeMovieStore::default(), fixed);
        assert!(!run(&rig, 1));
        assert_eq!(queries(&rig), Vec::new());
    }

    #[test]
    fn sent_movie_search_starts_nothing() {
        let rig = rig_with(vec![stub(1), stub(2)], FakeMovieStore::default(), fixed);
        offers(&rig, vec![offer("Stub.Movie.2021.1080p", 1, GIB, 5)]);
        assert!(run(&rig, 1));
        assert!(!run(&rig, 1));
        assert!(run(&rig, 2));
    }

    #[test]
    fn no_matching_release_records_not_found() {
        let rig = rig();
        assert!(run(&rig, 1));
        assert_eq!(last(&rig, 1), Some(at_june_1(SearchOutcome::NotFound)));
    }

    #[test]
    fn indexer_failure_records_failed() {
        let indexer = FakeIndexer {
            fail_search: true,
            ..FakeIndexer::default()
        };
        let rig = rig_using(vec![stub(1)], FakeMovieStore::default(), indexer, fixed);
        assert!(run(&rig, 1));
        assert_eq!(last(&rig, 1), Some(at_june_1(SearchOutcome::Failed)));
        assert_eq!(added(&rig), Vec::new());
    }

    fn one_offer(rig: &Rig) {
        offers(rig, vec![offer("Stub.Movie.2021.1080p", 1, GIB, 5)]);
    }

    #[test]
    fn rejected_add_releases_the_movie_claim() {
        let rig = rig();
        one_offer(&rig);
        *rig.client.result.lock().expect("lock") = Some(AddError::Rejected);
        assert!(run(&rig, 1));
        assert_eq!(last(&rig, 1), Some(at_june_1(SearchOutcome::Failed)));
        let again = block_on(rig.store.claim_movie_download(tmdb(1), &hash(1), JUNE_1));
        assert!(again.expect("claim"));
    }

    #[test]
    fn movie_filed_during_its_search_is_not_sent() {
        let rig = rig();
        one_offer(&rig);
        let task = search(&rig, 1).expect("search").expect("started");
        rig.store.library.lock().expect("lock").push(tmdb(1));
        block_on(task).expect("run");
        assert_eq!(added(&rig), Vec::new());
        assert_eq!(last(&rig, 1), None);
    }

    #[test]
    fn two_runners_sharing_a_movie_store_send_one_add() {
        let a = rig();
        one_offer(&a);
        let b = Arc::new(MovieDownloads::new(
            a.store.clone(),
            a.indexer.clone(),
            a.client.clone(),
            ReleaseRules::default(),
            fixed,
        ));
        let task_a = search(&a, 1).expect("search").expect("started");
        let task_b = block_on(b.search(tmdb(1)))
            .expect("search")
            .expect("started");
        block_on(task_a).expect("run a");
        block_on(task_b).expect("run b");
        assert_eq!(added(&a), [hash(1)]);
    }

    #[test]
    fn searching_a_movie_twice_starts_one_task() {
        let rig = rig();
        let first = search(&rig, 1).expect("search");
        assert!(first.is_some());
        assert!(search(&rig, 1).expect("search").is_none());
        drop(first);
        assert!(search(&rig, 1).expect("search").is_some());
    }

    #[test]
    fn unknown_movie_search_is_an_error() {
        let rig = rig();
        let result = search(&rig, 99);
        assert!(matches!(result, Err(Error::UnknownMovie)));
    }

    #[test]
    fn movie_search_clock_out_of_range_is_clock_error() {
        let rig = rig_with(vec![stub(1)], FakeMovieStore::default(), out_of_range);
        let result = search(&rig, 1);
        assert!(matches!(result, Err(Error::Clock)));
        assert_eq!(queries(&rig), Vec::new());
    }

    #[test]
    fn movie_search_store_failures_are_returned() {
        let failing_list = FakeMovieStore {
            fail_list: true,
            ..FakeMovieStore::default()
        };
        let failing_searches = FakeMovieStore {
            fail_searches: true,
            ..FakeMovieStore::default()
        };
        for store in [failing_list, failing_searches] {
            let rig = rig_with(vec![stub(1)], store, fixed);
            let result = search(&rig, 1);
            assert!(matches!(result, Err(Error::Store)));
            assert_eq!(queries(&rig), Vec::new());
        }
    }

    #[test]
    fn movie_store_write_failure_ends_the_task_with_it() {
        for offered in [false, true] {
            let store = FakeMovieStore {
                fail_writes: true,
                ..FakeMovieStore::default()
            };
            let rig = rig_with(vec![stub(1)], store, fixed);
            if offered {
                one_offer(&rig);
            }
            let task = search(&rig, 1).expect("search").expect("started");
            assert!(matches!(block_on(task), Err(Error::Store)));
            assert_eq!(added(&rig), Vec::new());
        }
    }

    #[test]
    fn movie_with_unmatchable_title_records_not_found_without_a_query() {
        let mut m = stub(1);
        m.summary.title = "???".to_owned();
        let rig = rig_with(vec![m], FakeMovieStore::default(), fixed);
        assert!(run(&rig, 1));
        assert_eq!(last(&rig, 1), Some(at_june_1(SearchOutcome::NotFound)));
        assert_eq!(queries(&rig), Vec::new());
    }

    type Listed = Vec<(u32, Option<Download>)>;

    /// Records the Movie queries run and the list shown at each pause; applies mid-pass changes.
    #[derive(Clone)]
    struct MoviePause {
        indexer: FakeIndexer,
        store: FakeMovieStore,
        seen: Arc<Mutex<Vec<usize>>>,
        downloads: Arc<MovieDownloads<FakeMovieStore, FakeIndexer, FakeClient>>,
        shown: Arc<Mutex<Vec<Listed>>>,
        claim: Option<TmdbId>,
        drop: Option<TmdbId>,
    }

    impl Pause for MoviePause {
        fn pause(&self) -> impl Future<Output = ()> + Send {
            let count = self.indexer.movie_queries.lock().expect("lock").len();
            self.seen.lock().expect("lock").push(count);
            let rows = block_on(self.downloads.movies()).unwrap_or_default();
            let rows = rows.into_iter().map(|(m, _, d)| (m.summary.id.get(), d));
            self.shown.lock().expect("lock").push(rows.collect());
            if let Some(id) = self.claim {
                let sent = outcome(JUNE_1, SearchOutcome::Sent(hash(9)));
                set(&mut self.store.searches.lock().expect("lock"), id, sent);
            }
            if let Some(id) = self.drop {
                self.store
                    .rows
                    .lock()
                    .expect("lock")
                    .retain(|m| m.summary.id != id);
            }
            std::future::ready(())
        }
    }

    fn pause(rig: &Rig) -> MoviePause {
        MoviePause {
            indexer: rig.indexer.clone(),
            store: rig.store.clone(),
            seen: Arc::default(),
            downloads: Arc::clone(&rig.downloads),
            shown: Arc::default(),
            claim: None,
            drop: None,
        }
    }

    fn pass(rig: &Rig, pause: &MoviePause) -> Result<(), Error> {
        block_on(rig.downloads.search_wanted(pause))
    }

    fn queried(rig: &Rig) -> Vec<TmdbId> {
        queries(rig).into_iter().map(|q| q.0).collect()
    }

    fn unreleased(id: u32) -> Movie {
        let mut m = stub(id);
        m.digital_release = Some(date("2099-01-01"));
        m
    }

    fn person(id: u32, credits: &[u32]) -> Person {
        Person {
            id: tmdb(id),
            name: "Stub Director".to_owned(),
            profile_url: Some("https://image.tmdb.org/t/p/w185/p.jpg".to_owned()),
            movies: credits.iter().map(|&c| tmdb(c)).collect(),
        }
    }

    fn credits_metadata() -> FakeMovieMetadata {
        FakeMovieMetadata {
            movies: vec![stub(11), unreleased(12), stub(15)],
            persons: vec![person(21, &[15, 11, 12, 13, 11]), person(22, &[11])],
            ..Default::default()
        }
    }

    fn person_rig() -> Rig {
        rig_with(Vec::new(), FakeMovieStore::default(), fixed)
    }

    #[test]
    fn person_search_trims_the_query_and_rejects_a_blank_one() {
        let listed = PersonSummary {
            id: tmdb(21),
            name: "Stub Director".to_owned(),
            profile_url: None,
            known_for: vec!["Stub Movie".to_owned()],
        };
        let metadata = FakeMovieMetadata {
            people: vec![listed],
            movies: vec![stub(1)],
            ..Default::default()
        };
        let movies = movies(&metadata, &FakeMovieStore::default());
        assert!(matches!(
            block_on(movies.search_people("  ")),
            Err(Error::EmptyQuery)
        ));
        assert!(metadata.people_queries.lock().expect("lock").is_empty());
        let found = block_on(movies.search_people(" tarantino ")).expect("search");
        assert_eq!(found, metadata.people);
        assert_eq!(
            *metadata.people_queries.lock().expect("lock"),
            ["tarantino"]
        );
    }

    #[test]
    fn subscribing_to_a_person_stores_every_known_credit() {
        let metadata = credits_metadata();
        let rig = person_rig();
        let result = block_on(movies_on(&metadata, &rig).subscribe_person(tmdb(21)));
        assert!(matches!(result, Ok(Subscribed::Created(Some(_)))));
        assert_eq!(
            *rig.store.rows.lock().expect("lock"),
            [stub(11), unreleased(12), stub(15)]
        );
        assert_eq!(
            *rig.store.people.lock().expect("lock"),
            [person(21, &[11, 12, 15])]
        );
        assert_eq!(
            *metadata.asked.lock().expect("lock"),
            [tmdb(11), tmdb(12), tmdb(13), tmdb(15)]
        );
    }

    #[test]
    fn subscribing_to_a_person_searches_released_movies_with_the_pause_between() {
        let metadata = credits_metadata();
        let rig = person_rig();
        one_offer(&rig);
        let p = pause(&rig);
        let movies = Movies::new(
            metadata.clone(),
            rig.store.clone(),
            Arc::clone(&rig.downloads),
            p.clone(),
        );
        let Ok(Subscribed::Created(Some(task))) = block_on(movies.subscribe_person(tmdb(21)))
        else {
            unreachable!("subscribing started a search");
        };
        block_on(task).expect("run");
        assert_eq!(queried(&rig), [tmdb(11), tmdb(15)]);
        assert_eq!(*p.seen.lock().expect("lock"), [1, 2]);
    }

    #[test]
    fn a_movie_already_sent_is_not_searched_again_for_a_second_subscription() {
        let metadata = credits_metadata();
        let rig = person_rig();
        one_offer(&rig);
        let movies = movies_on(&metadata, &rig);
        let Ok(Subscribed::Created(Some(first))) = block_on(movies.subscribe(tmdb(11))) else {
            unreachable!("subscribing started a search");
        };
        block_on(first).expect("run");
        let Ok(Subscribed::Created(Some(second))) = block_on(movies.subscribe_person(tmdb(22)))
        else {
            unreachable!("subscribing started a task");
        };
        block_on(second).expect("run");
        assert_eq!(added(&rig).len(), 1);
        assert_eq!(queries(&rig).len(), 1);
        let rows = rig.store.rows.lock().expect("lock");
        assert_eq!(rows.iter().filter(|m| m.summary.id == tmdb(11)).count(), 1);
    }

    #[test]
    fn subscribing_to_an_unknown_person_stores_nothing() {
        let metadata = credits_metadata();
        let rig = person_rig();
        let result = block_on(movies_on(&metadata, &rig).subscribe_person(tmdb(99)));
        assert!(matches!(result, Err(Error::UnknownPerson)));
        assert!(rig.store.rows.lock().expect("lock").is_empty());
        assert!(rig.store.people.lock().expect("lock").is_empty());
        assert!(metadata.asked.lock().expect("lock").is_empty());
    }

    #[test]
    fn a_credit_the_source_fails_on_stores_nothing() {
        let metadata = FakeMovieMetadata {
            failing: vec![tmdb(12)],
            ..credits_metadata()
        };
        let rig = person_rig();
        let result = block_on(movies_on(&metadata, &rig).subscribe_person(tmdb(21)));
        assert!(matches!(result, Err(Error::Metadata)));
        assert!(rig.store.rows.lock().expect("lock").is_empty());
        assert!(rig.store.people.lock().expect("lock").is_empty());
    }

    #[test]
    fn subscribing_to_a_person_twice_is_existing_and_starts_no_search() {
        let metadata = credits_metadata();
        let rig = person_rig();
        let movies = movies_on(&metadata, &rig);
        let first = block_on(movies.subscribe_person(tmdb(21)));
        assert!(matches!(first, Ok(Subscribed::Created(Some(_)))));
        assert!(matches!(
            block_on(movies.subscribe_person(tmdb(21))),
            Ok(Subscribed::Existing)
        ));
        assert_eq!(rig.store.people.lock().expect("lock").len(), 1);
    }

    #[test]
    fn a_person_search_task_ends_with_its_store_error() {
        let cases = [
            (
                "search cannot start",
                FakeMovieStore {
                    fail_searches: true,
                    ..Default::default()
                },
            ),
            (
                "search task fails",
                FakeMovieStore {
                    fail_writes: true,
                    ..Default::default()
                },
            ),
        ];
        for (case, store) in cases {
            let rig = rig_with(vec![stub(11)], store, fixed);
            one_offer(&rig);
            let movies = Movies::new(
                credits_metadata(),
                FakeMovieStore::default(),
                Arc::clone(&rig.downloads),
                NoPause,
            );
            let Ok(Subscribed::Created(Some(task))) = block_on(movies.subscribe_person(tmdb(22)))
            else {
                unreachable!("subscribing started a task");
            };
            assert!(matches!(block_on(task), Err(Error::Store)), "{case}");
        }
    }

    #[test]
    fn a_person_store_failure_stores_nothing() {
        let store = FakeMovieStore {
            fail_writes: true,
            ..Default::default()
        };
        let rig = rig_with(Vec::new(), store, fixed);
        let result = block_on(movies_on(&credits_metadata(), &rig).subscribe_person(tmdb(21)));
        assert!(matches!(result, Err(Error::Store)));
        assert!(rig.store.rows.lock().expect("lock").is_empty());
        assert!(rig.store.people.lock().expect("lock").is_empty());
    }

    #[test]
    fn unsubscribing_a_person_removes_only_that_person() {
        let metadata = credits_metadata();
        let rig = person_rig();
        let movies = movies_on(&metadata, &rig);
        block_on(movies.subscribe_person(tmdb(21))).expect("subscribe");
        block_on(movies.subscribe_person(tmdb(22))).expect("subscribe");
        assert!(block_on(movies.unsubscribe_person(tmdb(21))).is_ok());
        let left: Vec<_> = rig
            .store
            .people
            .lock()
            .expect("lock")
            .iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(left, [tmdb(22)]);
        assert!(matches!(
            block_on(movies.unsubscribe_person(tmdb(21))),
            Err(Error::UnknownPerson)
        ));
    }

    #[test]
    fn a_failed_person_removal_is_a_store_error() {
        let store = FakeMovieStore {
            fail_writes: true,
            ..Default::default()
        };
        let rig = rig_with(Vec::new(), store, fixed);
        let result = block_on(movies_on(&credits_metadata(), &rig).unsubscribe_person(tmdb(21)));
        assert!(matches!(result, Err(Error::Store)));
    }

    #[test]
    fn subscribed_people_come_from_the_store() {
        let cases = [
            (
                "listed",
                false,
                Some(vec![(1, "Ann"), (2, "Ann"), (3, "Bob")]),
            ),
            ("failing store", true, None),
        ];
        for (case, fail_list, expected) in cases {
            let store = FakeMovieStore {
                fail_list,
                ..Default::default()
            };
            for (id, name) in [(3, "Bob"), (2, "Ann"), (1, "Ann")] {
                block_on(store.insert_person(tmdb(id), name, None, &[])).expect("insert");
            }
            let rig = rig_with(Vec::new(), store, fixed);
            let result = block_on(movies_on(&credits_metadata(), &rig).subscribed_people());
            match expected {
                Some(list) => {
                    let want: Vec<_> = list.iter().map(|&(i, n)| (tmdb(i), n.to_owned())).collect();
                    assert_eq!(result.expect("list"), want, "{case}");
                }
                None => assert!(matches!(result, Err(Error::Store)), "{case}"),
            }
        }
    }

    #[test]
    fn a_person_task_skips_a_movie_no_longer_stored() {
        let rig = rig_with(vec![stub(15)], FakeMovieStore::default(), fixed);
        one_offer(&rig);
        let movies = Movies::new(
            credits_metadata(),
            FakeMovieStore::default(),
            Arc::clone(&rig.downloads),
            NoPause,
        );
        let Ok(Subscribed::Created(Some(task))) = block_on(movies.subscribe_person(tmdb(21)))
        else {
            unreachable!("subscribing started a task");
        };
        assert!(block_on(task).is_ok());
        assert_eq!(queried(&rig), [tmdb(15)]);
    }

    #[test]
    fn a_persons_movies_are_searching_before_the_task_runs() {
        let rig = person_rig();
        let task =
            block_on(movies_on(&credits_metadata(), &rig).subscribe_person(tmdb(21))).expect("ok");
        let searching = Some(Download::Searching);
        assert_eq!(
            listed(&rig),
            [(11, searching.clone()), (12, None), (15, searching)]
        );
        drop(task);
        assert_eq!(listed(&rig), [(11, None), (12, None), (15, None)]);
    }

    #[test]
    fn a_queued_movie_stays_searching_during_the_pause() {
        let rig = person_rig();
        let p = pause(&rig);
        let movies = Movies::new(
            credits_metadata(),
            rig.store.clone(),
            Arc::clone(&rig.downloads),
            p.clone(),
        );
        let Ok(Subscribed::Created(Some(task))) = block_on(movies.subscribe_person(tmdb(21)))
        else {
            unreachable!("subscribing started a task");
        };
        block_on(task).expect("run");
        let not_found = Some(Download::NotFound {
            searched_at: JUNE_1,
        });
        assert_eq!(
            p.shown.lock().expect("lock")[0],
            [(11, not_found), (12, None), (15, Some(Download::Searching))]
        );
    }

    #[test]
    fn a_queued_movie_no_longer_wanted_is_not_searched() {
        for case in ["removed", "in the Library"] {
            let rig = person_rig();
            let p = pause(&rig);
            let movies = Movies::new(
                credits_metadata(),
                rig.store.clone(),
                Arc::clone(&rig.downloads),
                p.clone(),
            );
            let Ok(Subscribed::Created(Some(task))) = block_on(movies.subscribe_person(tmdb(21)))
            else {
                unreachable!("subscribing started a task");
            };
            if case == "removed" {
                let mut rows = rig.store.rows.lock().expect("lock");
                rows.retain(|m| m.summary.id != tmdb(11));
            } else {
                rig.store.library.lock().expect("lock").push(tmdb(11));
            }
            let result = block_on(task);
            assert_eq!(queried(&rig), [tmdb(15)], "{case}");
            assert_eq!(*p.seen.lock().expect("lock"), [1], "{case}");
            assert!(result.is_ok(), "{case}");
        }
    }

    fn refresh_rig(people: &[(u32, &[u32])], rows: Vec<Movie>, store: FakeMovieStore) -> Rig {
        store
            .people
            .lock()
            .expect("lock")
            .extend(people.iter().map(|&(id, covered)| person(id, covered)));
        rig_with(rows, store, fixed)
    }

    fn refresh_metadata(first: Movie) -> FakeMovieMetadata {
        FakeMovieMetadata {
            movies: vec![first, stub(12), unreleased(15)],
            persons: vec![person(22, &[15, 13, 12, 11, 12])],
            ..Default::default()
        }
    }

    fn covers(rig: &Rig, id: u32) -> Vec<TmdbId> {
        let people = rig.store.people.lock().expect("lock");
        people
            .iter()
            .find(|p| p.id == tmdb(id))
            .map_or_else(Vec::new, |p| p.movies.clone())
    }

    fn ids(ids: &[u32]) -> Vec<TmdbId> {
        ids.iter().map(|&id| tmdb(id)).collect()
    }

    #[test]
    fn refresh_adds_the_new_credits_of_a_subscribed_person() {
        let metadata = refresh_metadata(stub(11));
        let rig = refresh_rig(
            &[(21, &[]), (22, &[11])],
            vec![stub(11)],
            FakeMovieStore::default(),
        );
        assert!(block_on(movies_on(&metadata, &rig).refresh_people()).is_ok());
        assert_eq!(
            *rig.store.rows.lock().expect("lock"),
            [stub(11), stub(12), unreleased(15)]
        );
        assert_eq!(covers(&rig, 22), ids(&[11, 12, 15]));
        assert_eq!(covers(&rig, 21), ids(&[]));
        assert_eq!(*metadata.asked.lock().expect("lock"), ids(&[12, 13, 15]));
    }

    #[test]
    fn refresh_starts_no_search_and_the_periodic_search_picks_up_a_released_new_movie() {
        let metadata = refresh_metadata(unreleased(11));
        let rig = refresh_rig(
            &[(21, &[]), (22, &[11])],
            vec![unreleased(11)],
            FakeMovieStore::default(),
        );
        one_offer(&rig);
        assert!(block_on(movies_on(&metadata, &rig).refresh_people()).is_ok());
        assert_eq!(queried(&rig), ids(&[]));
        assert_eq!(added(&rig), Vec::new());
        pass(&rig, &pause(&rig)).expect("pass");
        assert_eq!(queried(&rig), ids(&[12]));
    }

    #[test]
    fn a_person_tmdb_fails_on_is_skipped_and_the_others_still_refreshed() {
        let metadata = FakeMovieMetadata {
            failing: vec![tmdb(20)],
            ..refresh_metadata(stub(11))
        };
        let rig = refresh_rig(
            &[(20, &[]), (21, &[]), (22, &[11])],
            vec![stub(11)],
            FakeMovieStore::default(),
        );
        let result = block_on(movies_on(&metadata, &rig).refresh_people());
        assert!(matches!(result, Err(Error::Metadata)));
        assert_eq!(covers(&rig, 22), ids(&[11, 12, 15]));
        assert_eq!(
            *rig.store.rows.lock().expect("lock"),
            [stub(11), stub(12), unreleased(15)]
        );
    }

    #[test]
    fn a_credit_tmdb_fails_on_is_skipped_and_the_others_stored() {
        let metadata = FakeMovieMetadata {
            failing: vec![tmdb(14)],
            persons: vec![person(22, &[15, 14, 13, 12, 11, 12])],
            ..refresh_metadata(stub(11))
        };
        let rig = refresh_rig(&[(22, &[11])], vec![stub(11)], FakeMovieStore::default());
        let result = block_on(movies_on(&metadata, &rig).refresh_people());
        assert!(matches!(result, Err(Error::Metadata)));
        assert_eq!(
            *rig.store.rows.lock().expect("lock"),
            [stub(11), stub(12), unreleased(15)]
        );
        assert_eq!(covers(&rig, 22), ids(&[11, 12, 15]));
        assert_eq!(
            *metadata.asked.lock().expect("lock"),
            ids(&[12, 13, 14, 15])
        );
    }

    #[test]
    fn a_person_with_nothing_new_writes_nothing() {
        let metadata = FakeMovieMetadata {
            persons: vec![person(22, &[11, 12, 15]), person(23, &[11, 13])],
            ..refresh_metadata(stub(11))
        };
        let store = FakeMovieStore {
            fail_writes: true,
            ..Default::default()
        };
        let rig = refresh_rig(&[(22, &[11, 12, 15]), (23, &[11])], Vec::new(), store);
        assert!(block_on(movies_on(&metadata, &rig).refresh_people()).is_ok());
        assert_eq!(*metadata.asked.lock().expect("lock"), ids(&[13]));
    }

    #[test]
    fn a_store_failure_stops_the_people_pass() {
        let metadata = FakeMovieMetadata {
            persons: vec![person(22, &[15, 13, 12, 11, 12]), person(23, &[10])],
            ..refresh_metadata(stub(11))
        };
        let listing = FakeMovieStore {
            fail_list: true,
            ..Default::default()
        };
        let rig = refresh_rig(&[(22, &[11])], vec![stub(11)], listing);
        let result = block_on(movies_on(&metadata, &rig).refresh_people());
        assert!(matches!(result, Err(Error::Store)));
        assert!(metadata.asked.lock().expect("lock").is_empty());

        let writing = FakeMovieStore {
            fail_writes: true,
            ..Default::default()
        };
        let rig = refresh_rig(&[(22, &[11]), (23, &[])], vec![stub(11)], writing);
        let result = block_on(movies_on(&metadata, &rig).refresh_people());
        assert!(matches!(result, Err(Error::Store)));
        assert_eq!(*metadata.asked.lock().expect("lock"), ids(&[12, 13, 15]));
    }

    #[test]
    fn the_daily_refresh_updates_stored_movies_before_adding_new_credits() {
        let metadata = refresh_metadata(stub(11));
        let rig = refresh_rig(&[(22, &[11])], vec![stub(11)], FakeMovieStore::default());
        let errors = block_on(movies_on(&metadata, &rig).refresh_all());
        assert!(errors.is_empty());
        assert_eq!(*rig.store.updated.lock().expect("lock"), ids(&[11]));
        assert_eq!(
            *metadata.asked.lock().expect("lock"),
            ids(&[11, 12, 13, 15])
        );
        assert_eq!(covers(&rig, 22), ids(&[11, 12, 15]));
    }

    #[test]
    fn the_people_refresh_runs_after_a_failed_movie_refresh() {
        let metadata = refresh_metadata(stub(11));
        let store = FakeMovieStore {
            fail_update: true,
            ..Default::default()
        };
        let rig = refresh_rig(&[(22, &[11])], vec![stub(11)], store);
        let errors = block_on(movies_on(&metadata, &rig).refresh_all());
        assert!(matches!(errors.as_slice(), [Error::Store]));
        assert_eq!(covers(&rig, 22), ids(&[11, 12, 15]));
    }

    #[test]
    fn the_daily_refresh_returns_both_passes_errors_in_order() {
        let metadata = FakeMovieMetadata {
            failing: vec![tmdb(13)],
            ..refresh_metadata(stub(11))
        };
        let store = FakeMovieStore {
            fail_update: true,
            ..Default::default()
        };
        let rig = refresh_rig(&[(22, &[11])], vec![stub(11)], store);
        let errors = block_on(movies_on(&metadata, &rig).refresh_all());
        assert!(matches!(errors.as_slice(), [Error::Store, Error::Metadata]));
    }

    #[test]
    fn periodic_pass_searches_only_wanted_movies() {
        let store = FakeMovieStore::default();
        let sent = outcome(JUNE_1, SearchOutcome::Sent(hash(9)));
        set(&mut store.searches.lock().expect("lock"), tmdb(3), sent);
        let movies = vec![stub(1), unreleased(2), stub(3)];
        let rig = rig_with(movies, store, fixed);
        pass(&rig, &pause(&rig)).expect("pass");
        assert_eq!(queried(&rig), [tmdb(1)]);
    }

    #[test]
    fn not_found_and_failed_movies_are_retried() {
        let store = FakeMovieStore::default();
        {
            let mut searches = store.searches.lock().expect("lock");
            set(
                &mut searches,
                tmdb(1),
                outcome(JUNE_1, SearchOutcome::NotFound),
            );
            set(
                &mut searches,
                tmdb(2),
                outcome(JUNE_1, SearchOutcome::Failed),
            );
        }
        let rig = rig_with(vec![stub(1), stub(2)], store, clock);
        let later = JUNE_1 + 6 * 3600;
        CLOCK.set(later);
        pass(&rig, &pause(&rig)).expect("pass");
        assert_eq!(queried(&rig), [tmdb(1), tmdb(2)]);
        for id in [1, 2] {
            assert_eq!(
                last(&rig, id),
                Some(outcome(later, SearchOutcome::NotFound))
            );
        }
    }

    #[test]
    fn movie_becomes_wanted_when_its_date_passes() {
        let mut m = stub(1);
        m.digital_release = Some(date("2024-06-01"));
        let rig = rig_with(vec![m], FakeMovieStore::default(), clock);
        one_offer(&rig);
        CLOCK.set(MAY_31);
        pass(&rig, &pause(&rig)).expect("pass");
        assert_eq!(queries(&rig), Vec::new());
        CLOCK.set(JUNE_1);
        pass(&rig, &pause(&rig)).expect("pass");
        assert_eq!(queried(&rig), [tmdb(1)]);
        assert_eq!(added(&rig), [hash(1)]);
    }

    #[test]
    fn indexer_failure_does_not_stop_the_movie_pass() {
        let indexer = FakeIndexer {
            fail_search: true,
            ..FakeIndexer::default()
        };
        let movies = vec![stub(1), stub(2)];
        let rig = rig_using(movies, FakeMovieStore::default(), indexer, fixed);
        pass(&rig, &pause(&rig)).expect("pass");
        assert_eq!(queried(&rig), [tmdb(1), tmdb(2)]);
        for id in [1, 2] {
            assert_eq!(last(&rig, id), Some(at_june_1(SearchOutcome::Failed)));
        }
    }

    #[test]
    fn movies_changed_during_the_pass_are_skipped() {
        let movies = vec![stub(1), stub(2), stub(3)];
        let rig = rig_with(movies, FakeMovieStore::default(), fixed);
        let changing = MoviePause {
            claim: Some(tmdb(2)),
            drop: Some(tmdb(3)),
            ..pause(&rig)
        };
        pass(&rig, &changing).expect("pass");
        assert_eq!(queried(&rig), [tmdb(1)]);
    }

    #[test]
    fn store_failure_stops_the_movie_pass() {
        let store = FakeMovieStore {
            fail_list: true,
            ..FakeMovieStore::default()
        };
        let rig = rig_with(vec![stub(1)], store, fixed);
        assert!(matches!(pass(&rig, &pause(&rig)), Err(Error::Store)));
        assert_eq!(queries(&rig), Vec::new());
    }

    #[test]
    fn movie_searches_failure_stops_the_movie_pass() {
        let store = FakeMovieStore {
            fail_searches: true,
            ..FakeMovieStore::default()
        };
        let rig = rig_with(vec![stub(1)], store, fixed);
        assert!(matches!(pass(&rig, &pause(&rig)), Err(Error::Store)));
        assert_eq!(queries(&rig), Vec::new());
    }

    #[test]
    fn movie_store_write_failure_stops_the_movie_pass() {
        let store = FakeMovieStore {
            fail_writes: true,
            ..FakeMovieStore::default()
        };
        let rig = rig_with(vec![stub(1), stub(2)], store, fixed);
        assert!(matches!(pass(&rig, &pause(&rig)), Err(Error::Store)));
        assert_eq!(queried(&rig), [tmdb(1)]);
    }

    #[test]
    fn movie_pass_pauses_after_each_search() {
        let movies = vec![stub(1), unreleased(2), stub(3)];
        let rig = rig_with(movies, FakeMovieStore::default(), fixed);
        let pause = pause(&rig);
        pass(&rig, &pause).expect("pass");
        assert_eq!(*pause.seen.lock().expect("lock"), [1, 2]);
        assert_eq!(queried(&rig), [tmdb(1), tmdb(3)]);
    }

    #[test]
    fn movie_pass_clock_out_of_range_is_clock_error() {
        let rig = rig_with(vec![stub(1)], FakeMovieStore::default(), out_of_range);
        assert!(matches!(pass(&rig, &pause(&rig)), Err(Error::Clock)));
        assert_eq!(queries(&rig), Vec::new());
    }

    fn seed(rig: &Rig, id: u32, search: LastSearch) {
        set(
            &mut rig.store.searches.lock().expect("lock"),
            tmdb(id),
            search,
        );
    }

    #[test]
    fn movie_list_keeps_the_store_order() {
        let mut zulu = movie_with_id(2, None, None);
        zulu.summary.title = "Zulu".to_owned();
        let mut alpha = movie_with_id(1, Some("2024-05-01"), None);
        alpha.summary.title = "Alpha".to_owned();
        let rig = rig_with(vec![zulu, alpha], FakeMovieStore::default(), fixed);
        let rows = block_on(rig.downloads.movies()).expect("movies");
        let rows: Vec<_> = rows
            .into_iter()
            .map(|(m, status, _)| (m.summary.id.get(), m.summary.title, status))
            .collect();
        assert_eq!(
            rows,
            [
                (2, "Zulu".to_owned(), MovieStatus::NotReleased),
                (1, "Alpha".to_owned(), MovieStatus::Released),
            ]
        );
    }

    #[test]
    fn movie_list_shows_each_download_state() {
        let movies = (1..=5).map(stub).chain([unreleased(6)]).collect();
        let rig = rig_with(movies, FakeMovieStore::default(), fixed);
        seed(&rig, 1, outcome(10, SearchOutcome::NotFound));
        seed(&rig, 2, outcome(20, SearchOutcome::Failed));
        seed(&rig, 3, outcome(30, SearchOutcome::Sent(hash(1))));
        seed(&rig, 4, outcome(40, SearchOutcome::Sent(hash(2))));
        *rig.client.listed.lock().expect("lock") = vec![(hash(9), 99), (hash(1), 42)];
        let downloading = |progress| Some(Download::Downloading { progress });
        assert_eq!(
            listed(&rig),
            [
                (1, Some(Download::NotFound { searched_at: 10 })),
                (2, Some(Download::Failed { searched_at: 20 })),
                (3, downloading(Some(42))),
                (4, downloading(None)),
                (5, None),
                (6, None),
            ]
        );
    }

    #[test]
    fn movie_list_maps_states_by_id_not_position() {
        let rig = rig_with(vec![stub(1), stub(2)], FakeMovieStore::default(), fixed);
        seed(&rig, 2, outcome(20, SearchOutcome::Failed));
        seed(&rig, 1, outcome(10, SearchOutcome::NotFound));
        assert_eq!(
            listed(&rig),
            [
                (1, Some(Download::NotFound { searched_at: 10 })),
                (2, Some(Download::Failed { searched_at: 20 })),
            ]
        );
    }

    #[test]
    fn movie_list_shows_an_imported_movie_in_the_library_without_a_download() {
        let rig = rig_with(vec![stub(12), stub(11)], FakeMovieStore::default(), fixed);
        seed(&rig, 11, outcome(10, SearchOutcome::Sent(hash(1))));
        seed(&rig, 12, outcome(20, SearchOutcome::Sent(hash(2))));
        rig.store.library.lock().expect("lock").push(tmdb(11));
        *rig.client.listed.lock().expect("lock") = vec![(hash(1), 100), (hash(2), 100)];
        let rows: Vec<_> = block_on(rig.downloads.movies())
            .expect("movies")
            .into_iter()
            .map(|(m, status, download)| (m.summary.id.get(), status, download))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    12,
                    MovieStatus::Released,
                    Some(Download::Downloading {
                        progress: Some(100)
                    })
                ),
                (11, MovieStatus::InLibrary, None),
            ]
        );
    }

    #[test]
    fn movie_list_shows_an_import_failure() {
        let rig = rig_with(vec![stub(11), stub(12)], FakeMovieStore::default(), fixed);
        seed(
            &rig,
            11,
            LastSearch {
                import_error: Some("disk full".to_owned()),
                ..outcome(10, SearchOutcome::Sent(hash(1)))
            },
        );
        seed(&rig, 12, outcome(20, SearchOutcome::Sent(hash(2))));
        *rig.client.listed.lock().expect("lock") = vec![(hash(1), 100), (hash(2), 42)];
        assert_eq!(
            listed(&rig),
            [
                (
                    11,
                    Some(Download::ImportFailed {
                        error: "disk full".to_owned()
                    })
                ),
                (12, Some(Download::Downloading { progress: Some(42) })),
            ]
        );
    }

    #[test]
    fn movie_list_library_read_failure_is_returned() {
        let store = FakeMovieStore {
            fail_library: true,
            ..FakeMovieStore::default()
        };
        let rig = rig_with(vec![stub(1)], store, fixed);
        assert!(matches!(
            block_on(rig.downloads.movies()),
            Err(Error::Store)
        ));
    }

    #[test]
    fn movie_list_shows_searching_while_a_search_runs() {
        let rig = rig();
        let task = search(&rig, 1).expect("search").expect("started");
        assert_eq!(listed(&rig), [(1, Some(Download::Searching))]);
        block_on(task).expect("run");
        let not_found = Download::NotFound {
            searched_at: JUNE_1,
        };
        assert_eq!(listed(&rig), [(1, Some(not_found))]);
    }

    #[test]
    fn movie_list_progress_needs_one_client_call() {
        let rig = rig_with(vec![stub(1), stub(2)], FakeMovieStore::default(), fixed);
        listed(&rig);
        assert_eq!(rig.client.progress_calls.lock().expect("lock").len(), 0);
        seed(&rig, 1, outcome(10, SearchOutcome::Sent(hash(1))));
        seed(&rig, 2, outcome(20, SearchOutcome::Sent(hash(2))));
        listed(&rig);
        let calls = rig.client.progress_calls.lock().expect("lock").clone();
        assert_eq!(calls, [[hash(1), hash(2)]]);
    }

    #[test]
    fn movie_list_survives_a_client_failure() {
        let rig = rig();
        seed(&rig, 1, outcome(10, SearchOutcome::Sent(hash(1))));
        *rig.client.progress_down.lock().expect("lock") = true;
        let downloading = Download::Downloading { progress: None };
        assert_eq!(listed(&rig), [(1, Some(downloading))]);
    }

    #[test]
    fn movie_list_unreleased_movie_has_no_state() {
        let rig = rig_with(vec![unreleased(1)], FakeMovieStore::default(), fixed);
        seed(&rig, 1, outcome(10, SearchOutcome::Failed));
        assert_eq!(listed(&rig), [(1, None)]);
    }

    #[test]
    fn movie_list_store_failures_are_returned() {
        let failing_list = FakeMovieStore {
            fail_list: true,
            ..FakeMovieStore::default()
        };
        let failing_searches = FakeMovieStore {
            fail_searches: true,
            ..FakeMovieStore::default()
        };
        for store in [failing_list, failing_searches] {
            let rig = rig_with(vec![stub(1)], store, fixed);
            assert!(matches!(
                block_on(rig.downloads.movies()),
                Err(Error::Store)
            ));
        }
    }

    #[test]
    fn movie_list_clock_out_of_range_is_clock_error() {
        let rig = rig_with(vec![stub(1)], FakeMovieStore::default(), out_of_range);
        assert!(matches!(
            block_on(rig.downloads.movies()),
            Err(Error::Clock)
        ));
    }

    fn episodes(store: FakeStore, rig: &Rig) -> Arc<Downloads<FakeStore, FakeIndexer, FakeClient>> {
        Arc::new(Downloads::new(
            store,
            rig.indexer.clone(),
            rig.client.clone(),
            ReleaseRules::default(),
            fixed,
        ))
    }

    fn albums(
        store: FakeAlbumStore,
        rig: &Rig,
    ) -> AlbumDownloads<FakeAlbumStore, FakeIndexer, FakeClient> {
        let album = Album {
            id: MusicBrainzId::parse("00000000-0000-4000-8000-000000000001").expect("id"),
            title: "Stub Album".into(),
            year: Some(2020),
        };
        store
            .albums
            .lock()
            .expect("lock")
            .push((album, "Stub Artist".into()));
        AlbumDownloads::new(
            store,
            rig.indexer.clone(),
            rig.client.clone(),
            AlbumRules::default(),
            fixed,
        )
    }

    fn both(
        episodes: &Arc<Downloads<FakeStore, FakeIndexer, FakeClient>>,
        albums: &AlbumDownloads<FakeAlbumStore, FakeIndexer, FakeClient>,
        rig: &Rig,
    ) -> Vec<Error> {
        block_on(search_wanted(episodes, &rig.downloads, albums, &pause(rig)))
    }

    #[test]
    fn episode_failure_does_not_stop_the_movie_pass() {
        let rig = rig();
        let failing = FakeStore {
            fail: true,
            ..FakeStore::default()
        };
        let albums = albums(FakeAlbumStore::default(), &rig);
        let errors = both(&episodes(failing, &rig), &albums, &rig);
        assert!(matches!(errors.as_slice(), [Error::Store]));
        assert_eq!(queried(&rig), [tmdb(1)]);
    }

    #[test]
    fn album_pass_runs_after_failed_episode_and_movie_passes() {
        let rig = rig_with(vec![stub(1)], FakeMovieStore::default(), out_of_range);
        let failing = FakeStore {
            fail: true,
            ..FakeStore::default()
        };
        let albums = albums(FakeAlbumStore::default(), &rig);
        let errors = both(&episodes(failing, &rig), &albums, &rig);
        assert!(matches!(errors.as_slice(), [Error::Store, Error::Clock]));
        let queries = rig.indexer.album_queries.lock().expect("lock");
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].2, "Stub Album");
    }

    #[test]
    fn every_pass_error_is_returned_in_order() {
        let rig = rig_with(vec![stub(1)], FakeMovieStore::default(), out_of_range);
        let failing = FakeStore {
            fail: true,
            ..FakeStore::default()
        };
        let failing_albums = FakeAlbumStore {
            fail_wanted: true,
            ..FakeAlbumStore::default()
        };
        let albums = albums(failing_albums, &rig);
        let errors = both(&episodes(failing, &rig), &albums, &rig);
        assert!(matches!(
            errors.as_slice(),
            [Error::Store, Error::Clock, Error::Store]
        ));
    }

    struct ImportRig {
        store: FakeMovieStore,
        client: FakeClient,
        library: FakeLibrary,
    }

    fn import_rig(movies: &[Movie]) -> ImportRig {
        let store = FakeMovieStore::default();
        store.rows.lock().expect("lock").extend_from_slice(movies);
        ImportRig {
            store,
            client: FakeClient::default(),
            library: FakeLibrary::default(),
        }
    }

    fn claim(rig: &ImportRig, id: u32, n: u32) {
        let claimed = block_on(rig.store.claim_movie_download(tmdb(id), &hash(n), JUNE_1));
        assert!(claimed.expect("claim"));
    }

    fn complete(rig: &ImportRig, n: u32, percent: u8, files: &[(&str, u64)]) {
        rig.client
            .listed
            .lock()
            .expect("lock")
            .push((hash(n), percent));
        let files = files
            .iter()
            .map(|(name, size)| DownloadedFile {
                name: PathBuf::from(name),
                path: Path::new("/downloads").join(name),
                size: *size,
            })
            .collect();
        rig.client
            .files
            .lock()
            .expect("lock")
            .push((hash(n), files));
    }

    fn import_pass(rig: &ImportRig) -> Result<(), Error> {
        let imports = MovieImports::new(rig.store.clone(), rig.client.clone(), rig.library.clone());
        block_on(imports.run())
    }

    fn copies(rig: &ImportRig) -> Vec<(String, String)> {
        let copies = rig.library.copies.lock().expect("lock");
        copies
            .iter()
            .map(|(to, from)| (to.join("/"), from.display().to_string()))
            .collect()
    }

    #[derive(Clone)]
    struct NoMetadata;

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl MusicMetadata for NoMetadata {
        async fn search_artists(&self, _query: &str) -> Result<Vec<ArtistSummary>, Error> {
            Err(Error::Metadata)
        }
        async fn artist(&self, _id: &MusicBrainzId) -> Result<Option<Artist>, Error> {
            Err(Error::Metadata)
        }
        async fn track_counts(&self, _album: &MusicBrainzId) -> Result<Vec<u32>, Error> {
            Err(Error::Metadata)
        }
    }

    fn import_both(rig: &ImportRig, lost: FakeClient, albums: FakeAlbumStore) -> Vec<Error> {
        let lost = LostDownloads::new(FakeSentDownloads::default(), lost, clock);
        let failing = FakeStore {
            fail: true,
            ..FakeStore::default()
        };
        let imports = EpisodeImports::new(failing, FakeClient::default(), FakeLibrary::default());
        let movie_imports =
            MovieImports::new(rig.store.clone(), rig.client.clone(), rig.library.clone());
        let album_imports = AlbumImports::new(
            albums,
            FakeClient::default(),
            FakeLibrary::default(),
            FakeTagReader::default(),
            NoMetadata,
        );
        block_on(follow_downloads(
            &lost,
            &imports,
            &movie_imports,
            &album_imports,
        ))
    }

    #[test]
    fn episode_import_failure_does_not_stop_the_movie_import() {
        let rig = import_rig(&[stub(11)]);
        claim(&rig, 11, 1);
        complete(&rig, 1, 100, &[("a.mkv", 10)]);
        let errors = import_both(&rig, FakeClient::default(), FakeAlbumStore::default());
        assert!(matches!(errors.as_slice(), [Error::Store]));
        assert_eq!(in_library(&rig), [tmdb(11)]);
    }

    #[test]
    fn import_errors_come_episode_then_movie_then_album() {
        let rig = import_rig(&[stub(11)]);
        claim(&rig, 11, 1);
        *rig.client.progress_down.lock().expect("lock") = true;
        let failing_albums = FakeAlbumStore {
            fail_searches: true,
            ..FakeAlbumStore::default()
        };
        let errors = import_both(&rig, FakeClient::default(), failing_albums);
        assert!(matches!(
            errors.as_slice(),
            [Error::Store, Error::TorrentClient, Error::Store]
        ));
    }

    #[test]
    fn lost_downloads_are_followed_before_the_imports_and_a_failure_stops_neither() {
        let rig = import_rig(&[stub(11)]);
        claim(&rig, 11, 1);
        complete(&rig, 1, 100, &[("a.mkv", 10)]);
        let lost = FakeClient::default();
        *lost.progress_down.lock().expect("lock") = true;
        let failing_albums = FakeAlbumStore {
            fail_searches: true,
            ..FakeAlbumStore::default()
        };
        let errors = import_both(&rig, lost, failing_albums);
        assert!(
            matches!(
                errors.as_slice(),
                [Error::TorrentClient, Error::Store, Error::Store]
            ),
            "{errors:?}"
        );
        assert_eq!(in_library(&rig), [tmdb(11)]);
    }

    fn error_of(rig: &ImportRig, id: u32) -> Option<String> {
        let searches = block_on(rig.store.movie_searches()).expect("searches");
        searches
            .into_iter()
            .find(|(m, _)| *m == tmdb(id))
            .and_then(|(_, last)| last.import_error)
    }

    fn in_library(rig: &ImportRig) -> Vec<TmdbId> {
        rig.store.library.lock().expect("lock").clone()
    }

    fn client_calls(rig: &ImportRig) -> Vec<&'static str> {
        rig.client.calls.lock().expect("lock").clone()
    }

    #[test]
    fn completed_movie_download_is_copied_under_its_library_name_and_marked_in_library() {
        let rig = import_rig(&[stub(11)]);
        claim(&rig, 11, 1);
        complete(
            &rig,
            1,
            100,
            &[
                ("Stub.Movie.2021/movie.MKV", 10),
                ("Stub.Movie.2021/Sample/big.mkv", 50),
            ],
        );
        import_pass(&rig).expect("pass");
        assert_eq!(
            copies(&rig),
            [(
                "Stub Movie (2021)/Stub Movie (2021).mkv".to_owned(),
                "/downloads/Stub.Movie.2021/movie.MKV".to_owned()
            )]
        );
        assert_eq!(client_calls(&rig), ["progress", "files"]);
        assert_eq!(in_library(&rig), [tmdb(11)]);
    }

    #[test]
    fn failed_movie_import_is_stored_and_retried() {
        let rig = import_rig(&[stub(11)]);
        claim(&rig, 11, 1);
        complete(&rig, 1, 100, &[("a.mkv", 10)]);
        let first = ImportRig {
            library: FakeLibrary {
                fail: Some("busy".to_owned()),
                ..rig.library.clone()
            },
            store: rig.store.clone(),
            client: rig.client.clone(),
        };
        import_pass(&first).expect("first pass");
        assert_eq!(
            error_of(&rig, 11).as_deref(),
            Some("could not copy into the Library: busy")
        );
        assert_eq!(in_library(&rig), []);
        import_pass(&rig).expect("second pass");
        assert_eq!(in_library(&rig), [tmdb(11)]);
        assert_eq!(error_of(&rig, 11), None);
    }

    #[test]
    fn unfinished_movie_download_is_not_imported() {
        let rig = import_rig(&[stub(11)]);
        claim(&rig, 11, 1);
        complete(&rig, 1, 99, &[("a.mkv", 10)]);
        import_pass(&rig).expect("pass");
        assert_eq!(client_calls(&rig), ["progress"]);
        assert_eq!(copies(&rig), []);
        assert_eq!(error_of(&rig, 11), None);
    }

    #[test]
    fn each_movie_is_imported_from_its_own_download() {
        let mut sequel = stub(12);
        sequel.summary.title = "Stub Sequel".to_owned();
        sequel.summary.release_date = Some(date("2022-03-01"));
        let rig = import_rig(&[stub(11), sequel]);
        claim(&rig, 11, 1);
        claim(&rig, 12, 2);
        complete(&rig, 1, 100, &[("a.mkv", 10)]);
        complete(&rig, 2, 100, &[("b.mkv", 10)]);
        import_pass(&rig).expect("pass");
        assert_eq!(
            copies(&rig),
            [
                (
                    "Stub Movie (2021)/Stub Movie (2021).mkv".to_owned(),
                    "/downloads/a.mkv".to_owned()
                ),
                (
                    "Stub Sequel (2022)/Stub Sequel (2022).mkv".to_owned(),
                    "/downloads/b.mkv".to_owned()
                ),
            ]
        );
        assert_eq!(in_library(&rig), [tmdb(11), tmdb(12)]);
    }

    #[test]
    fn movie_in_the_library_or_without_a_sent_download_makes_no_client_call() {
        for row in ["in the library", "not found", "never searched"] {
            let rig = import_rig(&[stub(11)]);
            match row {
                "in the library" => {
                    claim(&rig, 11, 1);
                    rig.store.library.lock().expect("lock").push(tmdb(11));
                }
                "not found" => set(
                    &mut rig.store.searches.lock().expect("lock"),
                    tmdb(11),
                    outcome(JUNE_1, SearchOutcome::NotFound),
                ),
                _ => {}
            }
            complete(&rig, 1, 100, &[("a.mkv", 10)]);
            import_pass(&rig).expect("pass");
            assert_eq!(client_calls(&rig), [] as [&str; 0], "{row}");
            assert_eq!(copies(&rig), [], "{row}");
        }
    }

    #[test]
    fn movie_import_client_down_ends_the_pass_and_stores_nothing() {
        let rig = import_rig(&[stub(11)]);
        claim(&rig, 11, 1);
        complete(&rig, 1, 100, &[("a.mkv", 10)]);
        *rig.client.progress_down.lock().expect("lock") = true;
        assert!(matches!(import_pass(&rig), Err(Error::TorrentClient)));
        assert_eq!(client_calls(&rig), ["progress"]);
        assert_eq!(in_library(&rig), []);
        assert_eq!(error_of(&rig, 11), None);
    }

    #[test]
    fn movie_import_store_failures_end_the_pass() {
        let rows = [
            "list_movies",
            "movie_searches",
            "library_movies",
            "mark_movie_imported",
            "record_movie_import_failure",
        ];
        for call in rows {
            let record = call == "record_movie_import_failure";
            let mut sequel = stub(12);
            sequel.summary.title = "Stub Sequel".to_owned();
            let rig = import_rig(&[stub(11), sequel]);
            claim(&rig, 11, 1);
            claim(&rig, 12, 2);
            complete(&rig, 1, 100, &[("a.mkv", 10)]);
            complete(&rig, 2, 100, &[("b.mkv", 10)]);
            let store = FakeMovieStore {
                fail_list: call == "list_movies",
                fail_searches: call == "movie_searches",
                fail_library: call == "library_movies",
                fail_writes: record || call == "mark_movie_imported",
                ..rig.store.clone()
            };
            let library = FakeLibrary {
                fail: record.then(|| "busy".to_owned()),
                ..rig.library.clone()
            };
            let failing = ImportRig {
                store,
                library,
                ..rig
            };
            assert!(matches!(import_pass(&failing), Err(Error::Store)), "{call}");
            let calls = match call {
                "mark_movie_imported" => {
                    assert_eq!(copies(&failing).len(), 1, "{call}");
                    continue;
                }
                "record_movie_import_failure" => vec!["progress", "files"],
                _ => Vec::new(),
            };
            assert_eq!(client_calls(&failing), calls, "{call}");
        }
    }

    type TestWatching = MovieWatching<FakeMovieStore, FakeWatched, FakeIndexer, FakeClient>;

    fn watching(rig: &Rig, marks: &FakeWatched, now: fn() -> i64) -> TestWatching {
        MovieWatching::new(
            rig.store.clone(),
            marks.clone(),
            Arc::clone(&rig.downloads),
            now,
        )
    }

    fn watched_ids(w: &TestWatching, by: &Principal) -> Vec<u32> {
        block_on(w.movies(by))
            .expect("movies")
            .iter()
            .filter(|v| v.watched)
            .map(|v| v.movie.summary.id.get())
            .collect()
    }

    /// Movie 1 is Released, 2 comes out tomorrow, and 4 has no dates but is in the Library.
    fn shelf() -> Rig {
        let rig = rig_with(
            vec![
                stub(1),
                movie_with_id(2, Some("2024-06-02"), None),
                movie_with_id(4, None, None),
            ],
            FakeMovieStore::default(),
            fixed,
        );
        rig.store.library.lock().expect("lock").push(tmdb(4));
        rig
    }

    fn seed_mark(marks: &FakeWatched, user: i64, movie: u32) {
        marks
            .movie_marks
            .lock()
            .expect("lock")
            .insert((user, movie));
    }

    #[test]
    fn marking_a_released_movie_shows_it_watched_for_that_user_only() {
        let rig = shelf();
        let marks = FakeWatched::default();
        let w = watching(&rig, &marks, fixed);
        block_on(w.mark(&alice(), tmdb(1))).expect("mark");
        assert_eq!(watched_ids(&w, &alice()), [1]);
        assert_eq!(watched_ids(&w, &bob()), Vec::<u32>::new());
        assert_eq!(watched_ids(&w, &admin()), Vec::<u32>::new());
        let rows: Vec<_> = block_on(w.movies(&alice()))
            .expect("movies")
            .into_iter()
            .map(|v| (v.movie, v.status, v.download))
            .collect();
        assert_eq!(rows, block_on(rig.downloads.movies()).expect("movies"));
        seed_mark(&marks, 1, 4);
        assert_eq!(watched_ids(&w, &alice()), [1, 4]);
    }

    #[test]
    fn unmarking_a_movie_undoes_only_that_mark() {
        let rig = shelf();
        let w = watching(&rig, &FakeWatched::default(), fixed);
        for id in [1, 4] {
            block_on(w.mark(&alice(), tmdb(id))).expect("mark");
        }
        block_on(w.mark(&bob(), tmdb(1))).expect("mark");
        for attempt in ["first", "again"] {
            let result = block_on(w.unmark(&alice(), tmdb(4)));
            assert!(result.is_ok(), "{attempt}");
        }
        assert_eq!(watched_ids(&w, &alice()), [1]);
        assert_eq!(watched_ids(&w, &bob()), [1]);
        assert!(block_on(w.unmark(&alice(), tmdb(2))).is_ok());
    }

    #[test]
    fn a_library_movie_without_dates_is_markable_but_an_unreleased_one_is_not() {
        let rig = shelf();
        let marks = FakeWatched::default();
        let w = watching(&rig, &marks, fixed);
        assert!(block_on(w.mark(&alice(), tmdb(4))).is_ok(), "in Library");
        assert!(
            matches!(block_on(w.mark(&alice(), tmdb(2))), Err(Error::NotMarkable)),
            "out tomorrow"
        );
        let marked = marks.movie_marks.lock().expect("lock").clone();
        assert_eq!(marked, BTreeSet::from([(1, 4)]));
    }

    #[test]
    fn unknown_movies_cannot_be_marked_or_unmarked() {
        let rig = shelf();
        let marks = FakeWatched::default();
        seed_mark(&marks, 1, 99);
        let w = watching(&rig, &marks, fixed);
        assert!(
            matches!(
                block_on(w.mark(&alice(), tmdb(99))),
                Err(Error::UnknownMovie)
            ),
            "mark"
        );
        assert!(
            matches!(
                block_on(w.unmark(&alice(), tmdb(99))),
                Err(Error::UnknownMovie)
            ),
            "unmark"
        );
        assert!(marks.movie_marks.lock().expect("lock").contains(&(1, 99)));
    }

    #[test]
    fn the_admin_has_no_movie_marks_and_cannot_mark() {
        let rig = shelf();
        let marks = FakeWatched::default();
        seed_mark(&marks, 1, 1);
        let w = watching(&rig, &marks, fixed);
        let rows = block_on(w.movies(&admin())).expect("movies");
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|v| !v.watched));
        assert_eq!(marks.reads.load(Ordering::SeqCst), 0);
        let store = FakeMovieStore {
            fail_list: true,
            ..Default::default()
        };
        let broken = rig_with(vec![stub(1)], store, fixed);
        let w = watching(&broken, &marks, fixed);
        assert!(
            matches!(block_on(w.mark(&admin(), tmdb(1))), Err(Error::NotAUser)),
            "mark"
        );
        assert!(
            matches!(block_on(w.unmark(&admin(), tmdb(1))), Err(Error::NotAUser)),
            "unmark"
        );
        let marked = marks.movie_marks.lock().expect("lock").clone();
        assert_eq!(marked, BTreeSet::from([(1, 1)]));
    }

    #[test]
    fn movie_store_marks_and_clock_failures_reach_the_caller() {
        let cases = [
            (
                "marks",
                true,
                FakeMovieStore::default(),
                vec!["movies", "mark", "unmark"],
            ),
            (
                "list",
                false,
                FakeMovieStore {
                    fail_list: true,
                    ..Default::default()
                },
                vec!["movies", "mark", "unmark"],
            ),
            (
                "library",
                false,
                FakeMovieStore {
                    fail_library: true,
                    ..Default::default()
                },
                vec!["mark"],
            ),
        ];
        for (label, fail, store, calls) in cases {
            let rig = rig_with(vec![stub(1)], store, fixed);
            let marks = FakeWatched {
                fail,
                ..Default::default()
            };
            let w = watching(&rig, &marks, fixed);
            for call in calls {
                let result = match call {
                    "movies" => block_on(w.movies(&alice())).map(drop),
                    "mark" => block_on(w.mark(&alice(), tmdb(1))),
                    _ => block_on(w.unmark(&alice(), tmdb(1))),
                };
                assert!(matches!(result, Err(Error::Store)), "{label} {call}");
            }
        }
        let rig = rig();
        let w = watching(&rig, &FakeWatched::default(), out_of_range);
        assert!(
            matches!(block_on(w.mark(&alice(), tmdb(1))), Err(Error::Clock)),
            "clock"
        );
        assert!(
            matches!(
                block_on(w.mark(&alice(), tmdb(99))),
                Err(Error::UnknownMovie)
            ),
            "unknown before clock"
        );
    }

    #[test]
    fn a_movie_removed_and_stored_again_shows_its_mark() {
        let rig = rig();
        let w = watching(&rig, &FakeWatched::default(), fixed);
        block_on(w.mark(&alice(), tmdb(1))).expect("mark");
        rig.store
            .rows
            .lock()
            .expect("lock")
            .retain(|m| m.summary.id != tmdb(1));
        assert_eq!(block_on(w.movies(&alice())).expect("movies").len(), 0);
        rig.store.rows.lock().expect("lock").push(stub(1));
        assert_eq!(watched_ids(&w, &alice()), [1]);
    }
}
