//! In-memory fakes of the ports. Only a held `add` returns `Pending`, so `block_on` drives the rest.
#![expect(
    clippy::unused_async_trait_impl,
    reason = "fakes keep the async signature of the port"
)]

use std::cell::Cell;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;

use crate::{
    AddError, AirDate, Album, AlbumQuery, AlbumState, AlbumStore, Artist, ArtistStore,
    ArtistSummary, DownloadLink, DownloadedFile, Episode, EpisodeNumber, EpisodeQuery, Error,
    Indexer, InfoHash, Job, LastSearch, Library, LibraryPath, LibraryScanStore, LidarrArtist,
    LidarrMigrationStore, LidarrSource, Metadata, Movie, MovieQuery, MovieSummary, MusicBrainzId,
    MusicMetadata, Person, PersonSummary, Principal, RadarrMigrationStore, RadarrMovie,
    RadarrSource, Release, SavedShow, ScanRefusal, ScheduleStore, SearchOutcome, SeasonNumber,
    SentDownloadStore, Show, ShowFolder, ShowFolders, ShowStore, ShowSummary, ShowsByYear,
    SonarrMigrationStore, SonarrShow, SonarrSource, StoredShow, TagReader, TmdbId, Torrent,
    TorrentClient, TorrentSource, TrackTags, TvdbId, TvdbLookup, User, UserId, Username,
    WantedEpisodes, WatchedStore,
};

type Rows = Arc<Mutex<BTreeMap<u32, (ShowSummary, Vec<(Episode, bool)>)>>>;
type Searches = Arc<Mutex<BTreeMap<(u32, SeasonNumber, EpisodeNumber), LastSearch>>>;
type Results = Arc<Mutex<BTreeMap<(u16, u16), Vec<Release>>>>;
type Files = Arc<Mutex<Vec<(InfoHash, Vec<DownloadedFile>)>>>;
type Claims = Arc<Mutex<Vec<(InfoHash, Option<i64>)>>>;
type Paths = Arc<Mutex<BTreeMap<(u32, SeasonNumber, EpisodeNumber), String>>>;
type MovieQueries = Arc<Mutex<Vec<(TmdbId, String, u16)>>>;
type AlbumQueries = Arc<Mutex<Vec<(MusicBrainzId, String, String)>>>;
type Queries = Arc<Mutex<Vec<(TmdbId, String, SeasonNumber, EpisodeNumber)>>>;
/// Names the store writes and client calls in the order they happen.
pub(crate) type Log = Arc<Mutex<Vec<&'static str>>>;

/// The hash the fakes give the torrent behind link `n`.
pub(crate) fn hash(n: u32) -> InfoHash {
    InfoHash::parse(&format!("{n:040x}")).expect("hash")
}

thread_local!(static CLOCK: Cell<i64> = const { Cell::new(0) });

/// Sets the time `clock` reads on this thread.
pub(crate) fn set_clock(at: i64) {
    CLOCK.set(at);
}

pub(crate) fn clock() -> i64 {
    CLOCK.get()
}

/// Each claim with the start of its missing period; follows the port's rules.
#[derive(Clone, Default)]
pub(crate) struct FakeSentDownloads {
    pub(crate) claims: Claims,
}

impl SentDownloadStore for FakeSentDownloads {
    async fn sent_downloads(&self) -> Result<Vec<InfoHash>, Error> {
        let claims = self.claims.lock().expect("lock");
        Ok(claims.iter().map(|(hash, _)| hash.clone()).collect())
    }
    async fn record_missing(
        &self,
        missing: &[InfoHash],
        at: i64,
        lost_before: i64,
    ) -> Result<(), Error> {
        let mut claims = self.claims.lock().expect("lock");
        for (hash, since) in claims.iter_mut() {
            *since = missing.contains(hash).then(|| since.unwrap_or(at));
        }
        claims.retain(|(_, since)| since.is_none_or(|since| since > lost_before));
        Ok(())
    }
}

/// Seed Shows with `insert_show` and claims with `claim_download`, never into `searches` directly.
#[derive(Clone, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent failure switches of a fake"
)]
pub(crate) struct FakeStore {
    pub(crate) rows: Rows,
    pub(crate) searches: Searches,
    /// A stored Show with no entry wants everything.
    pub(crate) wanted_from: Arc<Mutex<BTreeMap<u32, AirDate>>>,
    /// The file of an Episode in the Library, if recorded.
    pub(crate) paths: Paths,
    pub(crate) log: Log,
    pub(crate) fail: bool,
    pub(crate) fail_records: bool,
    pub(crate) fail_updates: bool,
    pub(crate) lose_claims: bool,
    pub(crate) fail_wanted: bool,
    /// Listed by `list_shows` but with no stored Episodes.
    pub(crate) ghosts: Vec<ShowSummary>,
    /// Runs at the start of `show_episodes`.
    pub(crate) on_read: Option<fn()>,
}

impl FakeStore {
    fn in_library(&self, id: TmdbId, season: SeasonNumber, number: EpisodeNumber) -> bool {
        self.rows
            .lock()
            .expect("lock")
            .get(&id.get())
            .is_some_and(|(_, episodes)| {
                episodes
                    .iter()
                    .any(|(e, lib)| *lib && (e.season, e.number) == (season, number))
            })
    }

    fn left_out(&self, id: TmdbId, season: SeasonNumber, number: EpisodeNumber) -> bool {
        let rows = self.rows.lock().expect("lock");
        let wanted_from = self.wanted_from.lock().expect("lock");
        let (Some((_, episodes)), Some(&from)) = (rows.get(&id.get()), wanted_from.get(&id.get()))
        else {
            return false;
        };
        episodes.iter().any(|(e, _)| {
            (e.season, e.number) == (season, number)
                && WantedEpisodes::AiringFrom(from).leaves_out(e.air_date)
        })
    }
}

impl LibraryScanStore for FakeStore {
    async fn stored_show(&self, id: TmdbId) -> Result<Option<StoredShow>, Error> {
        let Some(wanted) = self.wanted_episodes(id).await? else {
            return Ok(None);
        };
        let rows = self.rows.lock().expect("lock");
        let paths = self.paths.lock().expect("lock");
        let episodes = rows.get(&id.get()).into_iter().flat_map(|(_, e)| e);
        let library = episodes
            .filter(|(_, in_library)| *in_library)
            .map(|(e, _)| {
                let path = paths.get(&(id.get(), e.season, e.number)).cloned();
                (e.season, e.number, path)
            })
            .collect();
        Ok(Some(StoredShow { wanted, library }))
    }
    async fn shows_with_files_under(&self, prefix: &str) -> Result<Vec<TmdbId>, Error> {
        if self.fail {
            return Err(Error::Store);
        }
        let paths = self.paths.lock().expect("lock");
        let ids: BTreeSet<_> = paths
            .iter()
            .filter(|(_, path)| path.starts_with(prefix))
            .map(|((id, ..), _)| *id)
            .collect();
        Ok(ids.into_iter().filter_map(TmdbId::new).collect())
    }
    async fn save_scanned_show(
        &self,
        show: &Show,
        files: &[(SeasonNumber, EpisodeNumber, String)],
        wanted: Option<WantedEpisodes>,
    ) -> Result<Option<SavedShow>, Error> {
        self.log.lock().expect("lock").push("save_scanned");
        let id = show.summary.id;
        if let Some(wanted) = wanted
            && self.insert_show(show).await?
        {
            self.set_wanted_episodes(id, wanted).await?;
        }
        if !self.update_episodes(id, &show.episodes).await? {
            return Ok(None);
        }
        let mut added = 0;
        for (season, number, path) in files {
            let mut rows = self.rows.lock().expect("lock");
            let mut episodes = rows.get_mut(&id.get()).into_iter().flat_map(|(_, e)| e);
            if let Some((_, in_library)) =
                episodes.find(|(e, _)| (e.season, e.number) == (*season, *number))
                && !*in_library
            {
                *in_library = true;
                let key = (id.get(), *season, *number);
                self.paths.lock().expect("lock").insert(key, path.clone());
                added += 1;
            }
        }
        let wanted = self.wanted_episodes(id).await?.ok_or(Error::Store)?;
        Ok(Some(SavedShow { added, wanted }))
    }
}

impl ShowStore for FakeStore {
    async fn insert_show(&self, show: &Show) -> Result<bool, Error> {
        if self.fail {
            return Err(Error::Store);
        }
        let mut rows = self.rows.lock().expect("lock");
        let Entry::Vacant(slot) = rows.entry(show.summary.id.get()) else {
            return Ok(false);
        };
        let mut episodes: Vec<_> = show.episodes.iter().cloned().map(|e| (e, false)).collect();
        episodes.sort_by_key(|(e, _)| (e.season, e.number));
        slot.insert((show.summary.clone(), episodes));
        Ok(true)
    }
    async fn update_episodes(&self, id: TmdbId, episodes: &[Episode]) -> Result<bool, Error> {
        if self.fail || self.fail_updates {
            return Err(Error::Store);
        }
        let mut rows = self.rows.lock().expect("lock");
        let Some((_, stored)) = rows.get_mut(&id.get()) else {
            return Ok(false);
        };
        for episode in episodes {
            let key = (episode.season, episode.number);
            match stored.iter_mut().find(|(e, _)| (e.season, e.number) == key) {
                Some((current, _)) => {
                    current.title.clone_from(&episode.title);
                    current.air_date = episode.air_date;
                }
                None => stored.push((episode.clone(), false)),
            }
        }
        stored.sort_by_key(|(e, _)| (e.season, e.number));
        Ok(true)
    }
    async fn list_shows(&self) -> Result<Vec<ShowSummary>, Error> {
        if self.fail {
            return Err(Error::Store);
        }
        let rows = self.rows.lock().expect("lock");
        let mut shows: Vec<_> = rows.values().map(|(s, _)| s.clone()).collect();
        shows.extend(self.ghosts.iter().cloned());
        shows.sort_by(|a, b| (&a.title, a.id).cmp(&(&b.title, b.id)));
        Ok(shows)
    }
    async fn show_episodes(&self, id: TmdbId) -> Result<Option<Vec<(Episode, bool)>>, Error> {
        if let Some(on_read) = self.on_read {
            on_read();
        }
        if self.fail {
            return Err(Error::Store);
        }
        let rows = self.rows.lock().expect("lock");
        Ok(rows.get(&id.get()).map(|(_, episodes)| episodes.clone()))
    }
    async fn delete_show(&self, id: TmdbId) -> Result<bool, Error> {
        if self.fail {
            return Err(Error::Store);
        }
        self.wanted_from.lock().expect("lock").remove(&id.get());
        self.paths
            .lock()
            .expect("lock")
            .retain(|(show, ..), _| *show != id.get());
        Ok(self.rows.lock().expect("lock").remove(&id.get()).is_some())
    }
    async fn wanted_episodes(&self, id: TmdbId) -> Result<Option<WantedEpisodes>, Error> {
        if self.fail || self.fail_wanted {
            return Err(Error::Store);
        }
        let rows = self.rows.lock().expect("lock");
        let wanted_from = self.wanted_from.lock().expect("lock");
        Ok(rows.contains_key(&id.get()).then(|| {
            let from = wanted_from.get(&id.get()).copied();
            from.map_or(WantedEpisodes::Everything, WantedEpisodes::AiringFrom)
        }))
    }
    async fn set_wanted_episodes(&self, id: TmdbId, wanted: WantedEpisodes) -> Result<bool, Error> {
        if self.wanted_episodes(id).await?.is_none() {
            return Ok(false);
        }
        let mut wanted_from = self.wanted_from.lock().expect("lock");
        match wanted {
            WantedEpisodes::Everything => {
                wanted_from.remove(&id.get());
            }
            WantedEpisodes::AiringFrom(from) => {
                wanted_from.entry(id.get()).or_insert(from);
            }
        }
        Ok(true)
    }
    async fn searches(
        &self,
        id: TmdbId,
    ) -> Result<Vec<(SeasonNumber, EpisodeNumber, LastSearch)>, Error> {
        let searches = self.searches.lock().expect("lock");
        Ok(searches
            .iter()
            .filter(|((show, ..), _)| *show == id.get())
            .map(|((_, season, number), last)| (*season, *number, last.clone()))
            .collect())
    }
    async fn record_search(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        search: &LastSearch,
    ) -> Result<(), Error> {
        if self.fail_records {
            return Err(Error::Store);
        }
        let mut searches = self.searches.lock().expect("lock");
        let slot = searches.entry((id.get(), season, number));
        if !matches!(&slot, Entry::Occupied(e) if matches!(e.get().outcome, SearchOutcome::Sent(_)))
        {
            slot.insert_entry(search.clone());
        }
        Ok(())
    }
    async fn claim_download(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
        at: i64,
    ) -> Result<bool, Error> {
        self.log.lock().expect("lock").push("claim");
        let imported = self.in_library(id, season, number);
        let left_out = self.left_out(id, season, number);
        let mut searches = self.searches.lock().expect("lock");
        let slot = searches.entry((id.get(), season, number));
        if self.lose_claims
            || imported
            || left_out
            || matches!(&slot, Entry::Occupied(e) if matches!(e.get().outcome, SearchOutcome::Sent(_)))
        {
            return Ok(false);
        }
        slot.insert_entry(LastSearch {
            at,
            outcome: SearchOutcome::Sent(hash.clone()),
            import_error: None,
        });
        Ok(true)
    }
    async fn release_download(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
        at: i64,
    ) -> Result<(), Error> {
        let imported = self.in_library(id, season, number);
        let mut searches = self.searches.lock().expect("lock");
        if !imported
            && let Some(last) = searches.get_mut(&(id.get(), season, number))
            && last.outcome == SearchOutcome::Sent(hash.clone())
        {
            *last = LastSearch {
                at,
                outcome: SearchOutcome::Failed,
                import_error: None,
            };
        }
        Ok(())
    }
    async fn mark_imported(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
    ) -> Result<bool, Error> {
        self.log.lock().expect("lock").push("import");
        if self.fail_records {
            return Err(Error::Store);
        }
        let mut searches = self.searches.lock().expect("lock");
        let mut rows = self.rows.lock().expect("lock");
        let Some(last) = searches.get_mut(&(id.get(), season, number)) else {
            return Ok(false);
        };
        let Some((_, in_library)) = rows
            .get_mut(&id.get())
            .and_then(|(_, episodes)| {
                episodes
                    .iter_mut()
                    .find(|(e, _)| (e.season, e.number) == (season, number))
            })
            .filter(|(_, in_library)| !in_library)
        else {
            return Ok(false);
        };
        if last.outcome != SearchOutcome::Sent(hash.clone()) {
            return Ok(false);
        }
        *in_library = true;
        last.import_error = None;
        Ok(true)
    }
    async fn record_import_failure(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
        error: &str,
    ) -> Result<(), Error> {
        self.log.lock().expect("lock").push("import_failure");
        if self.fail_records {
            return Err(Error::Store);
        }
        let imported = self.in_library(id, season, number);
        let mut searches = self.searches.lock().expect("lock");
        if !imported
            && let Some(last) = searches.get_mut(&(id.get(), season, number))
            && last.outcome == SearchOutcome::Sent(hash.clone())
        {
            last.import_error = Some(error.to_owned());
        }
        Ok(())
    }
}

type AlbumRows = Arc<Mutex<Vec<(Album, String)>>>;
type AlbumSearches = Arc<Mutex<Vec<(MusicBrainzId, LastSearch)>>>;

fn is_sent(searches: &[(MusicBrainzId, LastSearch)], id: &MusicBrainzId) -> bool {
    searches
        .iter()
        .any(|(s, last)| s == id && matches!(last.outcome, SearchOutcome::Sent(_)))
}

fn put_search(
    searches: &mut Vec<(MusicBrainzId, LastSearch)>,
    id: &MusicBrainzId,
    search: LastSearch,
) {
    match searches.iter_mut().find(|(s, _)| s == id) {
        Some((_, last)) => *last = search,
        None => searches.push((id.clone(), search)),
    }
}

/// Copies the return-value rules of the store adapter. `albums` holds every known Album with its
/// Artist's name, in the order a test inserts them.
#[derive(Clone, Default)]
pub(crate) struct FakeAlbumStore {
    pub(crate) albums: AlbumRows,
    pub(crate) library: Arc<Mutex<Vec<MusicBrainzId>>>,
    pub(crate) searches: AlbumSearches,
    /// Albums marked imported as Needs check.
    pub(crate) needs_check: Arc<Mutex<Vec<MusicBrainzId>>>,
    pub(crate) fail_wanted: bool,
    pub(crate) fail_searches: bool,
    pub(crate) fail_writes: bool,
}

impl FakeAlbumStore {
    fn knows(&self, id: &MusicBrainzId) -> bool {
        let albums = self.albums.lock().expect("lock");
        albums.iter().any(|(album, _)| album.id == *id)
    }
}

impl AlbumStore for FakeAlbumStore {
    async fn wanted_albums(&self) -> Result<Vec<(Album, String)>, Error> {
        if self.fail_wanted {
            return Err(Error::Store);
        }
        let library = self.library.lock().expect("lock");
        let albums = self.albums.lock().expect("lock");
        Ok(albums
            .iter()
            .filter(|(album, _)| !library.contains(&album.id))
            .cloned()
            .collect())
    }
    async fn album_searches(&self) -> Result<Vec<(MusicBrainzId, LastSearch)>, Error> {
        if self.fail_searches {
            return Err(Error::Store);
        }
        Ok(self.searches.lock().expect("lock").clone())
    }
    async fn record_album_search(
        &self,
        id: &MusicBrainzId,
        search: &LastSearch,
    ) -> Result<(), Error> {
        if self.fail_writes || matches!(search.outcome, SearchOutcome::Sent(_)) {
            return Err(Error::Store);
        }
        let known = self.knows(id);
        let mut searches = self.searches.lock().expect("lock");
        if known && !is_sent(&searches, id) {
            put_search(
                &mut searches,
                id,
                LastSearch {
                    import_error: None,
                    ..search.clone()
                },
            );
        }
        Ok(())
    }
    async fn claim_album_download(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        at: i64,
    ) -> Result<bool, Error> {
        if self.fail_writes {
            return Err(Error::Store);
        }
        let known = self.knows(id);
        let in_library = self.library.lock().expect("lock").contains(id);
        let mut searches = self.searches.lock().expect("lock");
        if !known || in_library || is_sent(&searches, id) {
            return Ok(false);
        }
        let claim = LastSearch {
            at,
            outcome: SearchOutcome::Sent(hash.clone()),
            import_error: None,
        };
        put_search(&mut searches, id, claim);
        Ok(true)
    }
    async fn release_album_download(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        at: i64,
    ) -> Result<(), Error> {
        let in_library = self.library.lock().expect("lock").contains(id);
        let mut searches = self.searches.lock().expect("lock");
        if !in_library
            && let Some((_, last)) = searches
                .iter_mut()
                .find(|(s, last)| s == id && last.outcome == SearchOutcome::Sent(hash.clone()))
        {
            *last = LastSearch {
                at,
                outcome: SearchOutcome::Failed,
                import_error: None,
            };
        }
        Ok(())
    }
    async fn mark_album_imported(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        needs_check: bool,
    ) -> Result<bool, Error> {
        if self.fail_writes {
            return Err(Error::Store);
        }
        let mut library = self.library.lock().expect("lock");
        let mut searches = self.searches.lock().expect("lock");
        let claimed = searches
            .iter_mut()
            .find(|(s, last)| s == id && last.outcome == SearchOutcome::Sent(hash.clone()));
        let Some((_, last)) = claimed.filter(|_| !library.contains(id)) else {
            return Ok(false);
        };
        last.import_error = None;
        library.push(id.clone());
        if needs_check {
            self.needs_check.lock().expect("lock").push(id.clone());
        }
        Ok(true)
    }
    async fn record_album_import_failure(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        error: &str,
    ) -> Result<(), Error> {
        if self.fail_writes {
            return Err(Error::Store);
        }
        let in_library = self.library.lock().expect("lock").contains(id);
        let mut searches = self.searches.lock().expect("lock");
        if !in_library
            && let Some((_, last)) = searches
                .iter_mut()
                .find(|(s, last)| s == id && last.outcome == SearchOutcome::Sent(hash.clone()))
        {
            last.import_error = Some(error.to_owned());
        }
        Ok(())
    }
}

/// Offers `results[(season, number)]` for each query. A torrent link is a number `n`, and its
/// torrent is `hash(n)` with the link's bytes as the file.
#[derive(Clone, Default)]
pub(crate) struct FakeIndexer {
    pub(crate) results: Results,
    pub(crate) queries: Queries,
    pub(crate) by_number: Arc<Mutex<Vec<bool>>>,
    pub(crate) movie_results: Arc<Mutex<Vec<Release>>>,
    pub(crate) movie_queries: MovieQueries,
    pub(crate) album_results: Arc<Mutex<Vec<Release>>>,
    pub(crate) album_queries: AlbumQueries,
    pub(crate) fetched: Arc<Mutex<Vec<String>>>,
    pub(crate) fail_search: bool,
    pub(crate) fail_torrent: bool,
}

impl Indexer for FakeIndexer {
    async fn search(&self, query: &EpisodeQuery<'_>) -> Result<Vec<Release>, Error> {
        self.queries.lock().expect("lock").push((
            query.show,
            query.title.to_owned(),
            query.season,
            query.number,
        ));
        self.by_number.lock().expect("lock").push(query.by_number);
        if self.fail_search {
            return Err(Error::Indexer);
        }
        let results = self.results.lock().expect("lock");
        Ok(results
            .get(&(query.season.get(), query.number.get()))
            .cloned()
            .unwrap_or_default())
    }
    async fn search_movie(&self, query: &MovieQuery<'_>) -> Result<Vec<Release>, Error> {
        self.movie_queries.lock().expect("lock").push((
            query.movie,
            query.title.to_owned(),
            query.year,
        ));
        if self.fail_search {
            return Err(Error::Indexer);
        }
        Ok(self.movie_results.lock().expect("lock").clone())
    }
    async fn search_album(&self, query: &AlbumQuery<'_>) -> Result<Vec<Release>, Error> {
        self.album_queries.lock().expect("lock").push((
            query.album.clone(),
            query.artist.to_owned(),
            query.title.to_owned(),
        ));
        if self.fail_search {
            return Err(Error::Indexer);
        }
        Ok(self.album_results.lock().expect("lock").clone())
    }
    async fn torrent(&self, link: &DownloadLink) -> Result<Torrent, Error> {
        self.fetched
            .lock()
            .expect("lock")
            .push(link.as_str().to_owned());
        if self.fail_torrent {
            return Err(Error::Indexer);
        }
        Ok(Torrent {
            hash: hash(link.as_str().parse().expect("numeric link")),
            source: TorrentSource::File(link.as_str().as_bytes().to_vec()),
        })
    }
}

/// Records every `add` and answers `result` (`None` is success); `add` stays pending while its
/// hash is in `held`. `progress` answers `listed` and `files` the hash's entry, failing on
/// `progress_down` / `files_down`; `calls` logs both in order.
#[derive(Clone, Default)]
pub(crate) struct FakeClient {
    pub(crate) adds: Arc<Mutex<Vec<Torrent>>>,
    pub(crate) result: Arc<Mutex<Option<AddError>>>,
    pub(crate) log: Log,
    pub(crate) held: Arc<Mutex<Vec<InfoHash>>>,
    pub(crate) listed: Arc<Mutex<Vec<(InfoHash, u8)>>>,
    pub(crate) progress_down: Arc<Mutex<bool>>,
    pub(crate) progress_calls: Arc<Mutex<Vec<Vec<InfoHash>>>>,
    pub(crate) files: Files,
    pub(crate) files_down: Arc<Mutex<bool>>,
    pub(crate) calls: Log,
}

impl TorrentClient for FakeClient {
    async fn add(&self, torrent: &Torrent) -> Result<(), AddError> {
        self.log.lock().expect("lock").push("add");
        std::future::poll_fn(|_| {
            if self.held.lock().expect("lock").contains(&torrent.hash) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        self.adds.lock().expect("lock").push(torrent.clone());
        self.result.lock().expect("lock").map_or(Ok(()), Err)
    }
    async fn progress(&self, hashes: &[InfoHash]) -> Result<Vec<(InfoHash, u8)>, Error> {
        self.calls.lock().expect("lock").push("progress");
        self.progress_calls
            .lock()
            .expect("lock")
            .push(hashes.to_vec());
        if *self.progress_down.lock().expect("lock") {
            return Err(Error::TorrentClient);
        }
        Ok(self.listed.lock().expect("lock").clone())
    }
    async fn files(&self, hash: &InfoHash) -> Result<Vec<DownloadedFile>, Error> {
        self.calls.lock().expect("lock").push("files");
        if *self.files_down.lock().expect("lock") {
            return Err(Error::TorrentClient);
        }
        Ok(self
            .files
            .lock()
            .expect("lock")
            .iter()
            .find(|(listed, _)| listed == hash)
            .map_or_else(Vec::new, |(_, files)| files.clone()))
    }
}

/// Records each copy as destination components -> source, or fails with `fail`. With `reclaim`,
/// the first claimed Episode is released and claimed again under that hash during the copy.
#[derive(Clone, Default)]
pub(crate) struct FakeLibrary {
    pub(crate) copies: Arc<Mutex<BTreeMap<Vec<String>, PathBuf>>>,
    pub(crate) fail: Option<String>,
    pub(crate) reclaim: Option<(FakeStore, InfoHash)>,
}

impl Library for FakeLibrary {
    async fn copy(&self, source: &Path, destination: &LibraryPath) -> Result<(), Error> {
        if let Some((store, new_hash)) = &self.reclaim {
            let claimed = store
                .searches
                .lock()
                .expect("lock")
                .iter()
                .find_map(|(key, last)| match &last.outcome {
                    SearchOutcome::Sent(old) => Some((*key, old.clone())),
                    _ => None,
                });
            if let Some(((show, season, number), old)) = claimed {
                let id = TmdbId::new(show).expect("id");
                store.release_download(id, season, number, &old, 0).await?;
                store
                    .claim_download(id, season, number, new_hash, 0)
                    .await?;
            }
        }
        if let Some(message) = &self.fail {
            return Err(Error::Library(message.clone()));
        }
        self.copies.lock().expect("lock").insert(
            destination.components().map(str::to_owned).collect(),
            source.to_path_buf(),
        );
        Ok(())
    }
}

/// Answers each seeded path's tags. Any other path fails as an unreadable file does in the
/// real reader: a Library error whose message names no path.
#[derive(Clone, Default)]
pub(crate) struct FakeTagReader {
    pub(crate) tags: Arc<Mutex<BTreeMap<PathBuf, TrackTags>>>,
}

impl TagReader for FakeTagReader {
    async fn tags(&self, file: &Path) -> Result<TrackTags, Error> {
        let seeded = self.tags.lock().expect("lock").get(file).cloned();
        seeded.ok_or_else(|| Error::Library("cannot open the file".to_owned()))
    }
}

pub(crate) fn user(n: i64, name: &str) -> Principal {
    Principal::User(User {
        id: UserId::new(n),
        username: Username::new(name.into()).expect("username"),
    })
}

pub(crate) fn alice() -> Principal {
    user(1, "alice")
}

pub(crate) fn bob() -> Principal {
    user(2, "bob")
}

pub(crate) fn admin() -> Principal {
    Principal::Admin(Username::new("admin".into()).expect("username"))
}

type Marks = Arc<Mutex<BTreeSet<(i64, u32, SeasonNumber, EpisodeNumber)>>>;

/// Marks per User and Show. `watched` answers in reverse (season, number) order and counts
/// `reads`, and `watched_movies` answers in descending id order, so a caller cannot rely on the
/// store's order.
#[derive(Clone, Default)]
pub(crate) struct FakeWatched {
    pub(crate) marks: Marks,
    pub(crate) movie_marks: Arc<Mutex<BTreeSet<(i64, u32)>>>,
    pub(crate) reads: Arc<AtomicUsize>,
    pub(crate) fail: bool,
}

impl WatchedStore for FakeWatched {
    async fn watched(
        &self,
        user: UserId,
        show: TmdbId,
    ) -> Result<Vec<(SeasonNumber, EpisodeNumber)>, Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(Error::Store);
        }
        let marks = self.marks.lock().expect("lock");
        Ok(marks
            .iter()
            .rev()
            .filter(|(u, s, ..)| (*u, *s) == (user.get(), show.get()))
            .map(|(_, _, season, number)| (*season, *number))
            .collect())
    }
    async fn mark_watched(
        &self,
        user: UserId,
        show: TmdbId,
        episodes: &[(SeasonNumber, EpisodeNumber)],
    ) -> Result<(), Error> {
        if self.fail {
            return Err(Error::Store);
        }
        let mut marks = self.marks.lock().expect("lock");
        for (season, number) in episodes {
            marks.insert((user.get(), show.get(), *season, *number));
        }
        Ok(())
    }
    async fn unmark_watched(
        &self,
        user: UserId,
        show: TmdbId,
        episodes: &[(SeasonNumber, EpisodeNumber)],
    ) -> Result<(), Error> {
        if self.fail {
            return Err(Error::Store);
        }
        let mut marks = self.marks.lock().expect("lock");
        for (season, number) in episodes {
            marks.remove(&(user.get(), show.get(), *season, *number));
        }
        Ok(())
    }
    async fn watched_movies(&self, user: UserId) -> Result<Vec<TmdbId>, Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(Error::Store);
        }
        let marks = self.movie_marks.lock().expect("lock");
        Ok(marks
            .iter()
            .rev()
            .filter(|(u, _)| *u == user.get())
            .filter_map(|(_, movie)| TmdbId::new(*movie))
            .collect())
    }
    async fn mark_movie_watched(&self, user: UserId, movie: TmdbId) -> Result<(), Error> {
        if self.fail {
            return Err(Error::Store);
        }
        self.movie_marks
            .lock()
            .expect("lock")
            .insert((user.get(), movie.get()));
        Ok(())
    }
    async fn unmark_movie_watched(&self, user: UserId, movie: TmdbId) -> Result<(), Error> {
        if self.fail {
            return Err(Error::Store);
        }
        self.movie_marks
            .lock()
            .expect("lock")
            .remove(&(user.get(), movie.get()));
        Ok(())
    }
}

/// Last runs keyed by [`Job::as_str`]. The flags are shared by clones, so a test can flip them
/// after a `Schedule` owns the store.
#[derive(Clone, Default)]
pub(crate) struct FakeScheduleStore {
    pub(crate) rows: Arc<Mutex<BTreeMap<&'static str, i64>>>,
    pub(crate) fail_reads: Arc<AtomicBool>,
    pub(crate) fail_writes: Arc<AtomicBool>,
}

impl ScheduleStore for FakeScheduleStore {
    async fn last_run(&self, job: Job) -> Result<Option<i64>, Error> {
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err(Error::Store);
        }
        Ok(self.rows.lock().expect("lock").get(job.as_str()).copied())
    }
    async fn set_last_run(&self, job: Job, at: i64) -> Result<(), Error> {
        if self.fail_writes.load(Ordering::SeqCst) {
            return Err(Error::Store);
        }
        self.rows.lock().expect("lock").insert(job.as_str(), at);
        Ok(())
    }
}

/// Metadata port fake: canned search results, Shows and Movies, with call recording and failure
/// switches.
#[derive(Clone, Default)]
pub(crate) struct FakeMetadata {
    pub(crate) results: Vec<ShowSummary>,
    pub(crate) shows: Arc<Mutex<Vec<Show>>>,
    pub(crate) movies: Vec<Movie>,
    pub(crate) queries: Arc<Mutex<Vec<String>>>,
    pub(crate) fail: bool,
    pub(crate) fail_ids: Vec<u32>,
    pub(crate) calls: Arc<Mutex<Vec<TmdbId>>>,
    /// TVDB id to TMDB id, for `show_by_tvdb`.
    pub(crate) tvdb: BTreeMap<u32, u32>,
    pub(crate) finds: Arc<Mutex<Vec<TvdbId>>>,
    /// TVDB ids whose find fails.
    pub(crate) fail_finds: Vec<u32>,
    /// The title and year of each `shows_by_year` call.
    pub(crate) by_year: Arc<Mutex<Vec<(String, u16)>>>,
}

impl ShowsByYear for FakeMetadata {
    async fn shows_by_year(&self, title: &str, year: u16) -> Result<Vec<ShowSummary>, Error> {
        let call = (title.to_owned(), year);
        self.by_year.lock().expect("lock").push(call);
        if self.fail {
            return Err(Error::Metadata);
        }
        Ok(self.results.clone())
    }
}

/// Show folders port fake: each folder's answer, and one count of every call.
#[derive(Clone, Default)]
pub(crate) struct FakeFolders {
    pub(crate) rows: Vec<(OsString, Result<ShowFolder, ScanRefusal>)>,
    /// Refuses `names`.
    pub(crate) refusal: Option<ScanRefusal>,
    pub(crate) calls: Arc<AtomicUsize>,
}

impl ShowFolders for FakeFolders {
    async fn names(&self) -> Result<Vec<OsString>, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.refusal {
            Some(refusal) => Err(Error::ScanRefused(refusal)),
            None => Ok(self.rows.iter().map(|(name, _)| name.clone()).collect()),
        }
    }
    async fn read(&self, name: &OsStr) -> Result<ShowFolder, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let row = self.rows.iter().find(|(row, _)| row == name);
        let answer = row.map_or(Err(ScanRefusal::FolderMissing), |(_, a)| a.clone());
        answer.map_err(Error::ScanRefused)
    }
}

impl Metadata for FakeMetadata {
    async fn search_shows(&self, query: &str) -> Result<Vec<ShowSummary>, Error> {
        if self.fail {
            return Err(Error::Metadata);
        }
        self.queries.lock().expect("lock").push(query.to_owned());
        Ok(self.results.clone())
    }
    async fn show(&self, id: TmdbId) -> Result<Option<Show>, Error> {
        self.calls.lock().expect("lock").push(id);
        if self.fail || self.fail_ids.contains(&id.get()) {
            return Err(Error::Metadata);
        }
        let shows = self.shows.lock().expect("lock");
        Ok(shows.iter().find(|s| s.summary.id == id).cloned())
    }
    async fn search_movies(&self, _query: &str) -> Result<Vec<MovieSummary>, Error> {
        Ok(Vec::new())
    }
    async fn movie(&self, id: TmdbId) -> Result<Option<Movie>, Error> {
        self.calls.lock().expect("lock").push(id);
        if self.fail || self.fail_ids.contains(&id.get()) {
            return Err(Error::Metadata);
        }
        Ok(self.movies.iter().find(|m| m.summary.id == id).cloned())
    }
    async fn search_people(&self, _query: &str) -> Result<Vec<PersonSummary>, Error> {
        Ok(Vec::new())
    }
    async fn person(&self, _id: TmdbId) -> Result<Option<Person>, Error> {
        Ok(None)
    }
}

impl TvdbLookup for FakeMetadata {
    async fn show_by_tvdb(&self, id: TvdbId) -> Result<Option<TmdbId>, Error> {
        self.finds.lock().expect("lock").push(id);
        if self.fail_finds.contains(&id.get()) {
            return Err(Error::Metadata);
        }
        Ok(self.tvdb.get(&id.get()).copied().and_then(TmdbId::new))
    }
}

/// sonarr port fake: canned series, a call count and a failure switch.
#[derive(Clone, Default)]
pub(crate) struct FakeSonarr {
    pub(crate) shows: Vec<SonarrShow>,
    pub(crate) calls: Arc<AtomicUsize>,
    pub(crate) fail: bool,
}

impl SonarrSource for FakeSonarr {
    async fn shows(&self, _url: &str, _api_key: &str) -> Result<Vec<SonarrShow>, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(Error::Sonarr);
        }
        Ok(self.shows.clone())
    }
}

type Migrated = Arc<
    Mutex<
        Vec<(
            TmdbId,
            Vec<(SeasonNumber, EpisodeNumber)>,
            Vec<(SeasonNumber, EpisodeNumber, String)>,
        )>,
    >,
>;

/// Answers as the real store does: records each Show's id, Episode numbers and the files of
/// its Episodes, ignoring other files; `fail_id` fails that Show with nothing recorded.
#[derive(Clone, Default)]
pub(crate) struct FakeMigrationStore {
    pub(crate) migrated: Migrated,
    pub(crate) fail_id: Option<u32>,
}

impl SonarrMigrationStore for FakeMigrationStore {
    async fn migrate_show(
        &self,
        show: &Show,
        files: &[(SeasonNumber, EpisodeNumber, String)],
    ) -> Result<(), Error> {
        if self.fail_id == Some(show.summary.id.get()) {
            return Err(Error::Store);
        }
        let numbers: Vec<_> = show.episodes.iter().map(|e| (e.season, e.number)).collect();
        let files = files
            .iter()
            .filter(|(s, n, _)| numbers.contains(&(*s, *n)))
            .cloned()
            .collect();
        self.migrated
            .lock()
            .expect("lock")
            .push((show.summary.id, numbers, files));
        Ok(())
    }
}

/// radarr port fake: canned movies, the url and key of each call, and a failure switch.
#[derive(Clone, Default)]
pub(crate) struct FakeRadarr {
    pub(crate) movies: Vec<RadarrMovie>,
    pub(crate) requests: Arc<Mutex<Vec<(String, String)>>>,
    pub(crate) fail: bool,
}

impl RadarrSource for FakeRadarr {
    async fn movies(&self, url: &str, api_key: &str) -> Result<Vec<RadarrMovie>, Error> {
        self.requests
            .lock()
            .expect("lock")
            .push((url.to_owned(), api_key.to_owned()));
        if self.fail {
            return Err(Error::Radarr);
        }
        Ok(self.movies.clone())
    }
}

type MigratedMovies = Arc<Mutex<Vec<(TmdbId, Option<String>)>>>;

/// Answers as the real store does: records each Movie's id and path, changed or not;
/// `fail_id` fails that Movie with nothing recorded.
#[derive(Clone, Default)]
pub(crate) struct FakeMovieMigrationStore {
    pub(crate) migrated: MigratedMovies,
    pub(crate) fail_id: Option<u32>,
}

impl RadarrMigrationStore for FakeMovieMigrationStore {
    async fn migrate_movie(&self, movie: &Movie, path: Option<&str>) -> Result<(), Error> {
        if self.fail_id == Some(movie.summary.id.get()) {
            return Err(Error::Store);
        }
        self.migrated
            .lock()
            .expect("lock")
            .push((movie.summary.id, path.map(str::to_owned)));
        Ok(())
    }
}

/// lidarr port fake: canned artists, the url and key of each call, and a failure switch.
#[derive(Clone, Default)]
pub(crate) struct FakeLidarr {
    pub(crate) artists: Vec<LidarrArtist>,
    pub(crate) requests: Arc<Mutex<Vec<(String, String)>>>,
    pub(crate) fail: bool,
}

impl LidarrSource for FakeLidarr {
    async fn artists(&self, url: &str, api_key: &str) -> Result<Vec<LidarrArtist>, Error> {
        self.requests
            .lock()
            .expect("lock")
            .push((url.to_owned(), api_key.to_owned()));
        if self.fail {
            return Err(Error::Lidarr);
        }
        Ok(self.artists.clone())
    }
}

/// `MusicBrainz` port fake: canned results, recorded queries and ids, and failure switches.
#[derive(Clone, Default)]
pub(crate) struct FakeMusicMetadata {
    pub(crate) found: Vec<ArtistSummary>,
    pub(crate) artists: Vec<(MusicBrainzId, Artist)>,
    pub(crate) queries: Arc<Mutex<Vec<String>>>,
    pub(crate) fail: bool,
    pub(crate) failing: Vec<MusicBrainzId>,
    pub(crate) asked: Arc<Mutex<Vec<MusicBrainzId>>>,
    pub(crate) counted: Arc<Mutex<Vec<MusicBrainzId>>>,
    pub(crate) counts: Vec<(MusicBrainzId, Vec<u32>)>,
}

impl MusicMetadata for FakeMusicMetadata {
    async fn search_artists(&self, query: &str) -> Result<Vec<ArtistSummary>, Error> {
        self.queries.lock().expect("lock").push(query.to_owned());
        if self.fail {
            return Err(Error::Metadata);
        }
        Ok(self.found.clone())
    }
    async fn artist(&self, id: &MusicBrainzId) -> Result<Option<Artist>, Error> {
        self.asked.lock().expect("lock").push(id.clone());
        if self.fail || self.failing.contains(id) {
            return Err(Error::Metadata);
        }
        Ok(self
            .artists
            .iter()
            .find(|(asked, _)| asked == id)
            .map(|(_, artist)| artist.clone()))
    }
    async fn track_counts(&self, album: &MusicBrainzId) -> Result<Vec<u32>, Error> {
        self.counted.lock().expect("lock").push(album.clone());
        if self.fail || self.failing.contains(album) {
            return Err(Error::Metadata);
        }
        Ok(self
            .counts
            .iter()
            .find(|(asked, _)| asked == album)
            .map_or_else(Vec::new, |(_, totals)| totals.clone()))
    }
}

type MigratedArtists = Arc<
    Mutex<
        Vec<(
            MusicBrainzId,
            Vec<MusicBrainzId>,
            Vec<(MusicBrainzId, String)>,
        )>,
    >,
>;

/// Records each Artist's id, Album ids and Album folders; `fail_id` fails that Artist with nothing
/// recorded. `subscribed` Artists are read back; `fail_artists` and `fail_albums` fail those reads.
#[derive(Clone, Default)]
pub(crate) struct FakeArtistMigrationStore {
    pub(crate) migrated: MigratedArtists,
    pub(crate) fail_id: Option<MusicBrainzId>,
    pub(crate) subscribed: Vec<Artist>,
    pub(crate) fail_artists: bool,
    pub(crate) fail_albums: bool,
}

impl ArtistStore for FakeArtistMigrationStore {
    async fn insert_artist(&self, _artist: &Artist) -> Result<bool, Error> {
        Ok(false)
    }

    async fn cover_albums(&self, _id: &MusicBrainzId, _albums: &[Album]) -> Result<bool, Error> {
        Ok(false)
    }

    async fn artists(&self) -> Result<Vec<ArtistSummary>, Error> {
        if self.fail_artists {
            return Err(Error::Store);
        }
        Ok(self.subscribed.iter().map(|a| a.summary.clone()).collect())
    }

    async fn albums(&self, id: &MusicBrainzId) -> Result<Option<Vec<(Album, AlbumState)>>, Error> {
        if self.fail_albums {
            return Err(Error::Store);
        }
        Ok(self
            .subscribed
            .iter()
            .find(|a| a.summary.id == *id)
            .map(|a| {
                a.albums
                    .iter()
                    .map(|album| (album.clone(), AlbumState::InLibrary { needs_check: false }))
                    .collect()
            }))
    }
}

impl LidarrMigrationStore for FakeArtistMigrationStore {
    async fn migrate_artist(
        &self,
        artist: &Artist,
        folders: &[(MusicBrainzId, String)],
    ) -> Result<(), Error> {
        if self.fail_id.as_ref() == Some(&artist.summary.id) {
            return Err(Error::Store);
        }
        let albums = artist.albums.iter().map(|a| a.id.clone()).collect();
        self.migrated.lock().expect("lock").push((
            artist.summary.id.clone(),
            albums,
            folders.to_vec(),
        ));
        Ok(())
    }
}
