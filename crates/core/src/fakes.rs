//! In-memory fakes of the ports. Only a held `add` returns `Pending`, so `block_on` drives the rest.
#![expect(
    clippy::unused_async_trait_impl,
    reason = "fakes keep the async signature of the port"
)]

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use crate::{
    AddError, DownloadLink, DownloadedFile, Episode, EpisodeNumber, EpisodeQuery, Error, Indexer,
    InfoHash, LastSearch, Release, SearchOutcome, SeasonNumber, Show, ShowStore, ShowSummary,
    TmdbId, Torrent, TorrentClient, TorrentSource,
};

type Rows = Arc<Mutex<BTreeMap<u32, (ShowSummary, Vec<(Episode, bool)>)>>>;
type Searches = Arc<Mutex<BTreeMap<(u32, SeasonNumber, EpisodeNumber), LastSearch>>>;
type Results = Arc<Mutex<BTreeMap<(u16, u16), Vec<Release>>>>;
type Queries = Arc<Mutex<Vec<(TmdbId, String, SeasonNumber, EpisodeNumber)>>>;
/// Names the store writes and client calls in the order they happen.
pub(crate) type Log = Arc<Mutex<Vec<&'static str>>>;

/// The hash the fakes give the torrent behind link `n`.
pub(crate) fn hash(n: u32) -> InfoHash {
    InfoHash::parse(&format!("{n:040x}")).expect("hash")
}

#[derive(Clone, Default)]
pub(crate) struct FakeStore {
    pub(crate) rows: Rows,
    pub(crate) searches: Searches,
    pub(crate) log: Log,
    pub(crate) fail: bool,
    pub(crate) fail_records: bool,
    pub(crate) lose_claims: bool,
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
    async fn list_shows(&self) -> Result<Vec<ShowSummary>, Error> {
        if self.fail {
            return Err(Error::Store);
        }
        let rows = self.rows.lock().expect("lock");
        let mut shows: Vec<_> = rows.values().map(|(s, _)| s.clone()).collect();
        shows.sort_by(|a, b| (&a.title, a.id).cmp(&(&b.title, b.id)));
        Ok(shows)
    }
    async fn show_episodes(&self, id: TmdbId) -> Result<Option<Vec<(Episode, bool)>>, Error> {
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
        Ok(self.rows.lock().expect("lock").remove(&id.get()).is_some())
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
        let mut searches = self.searches.lock().expect("lock");
        let slot = searches.entry((id.get(), season, number));
        if self.lose_claims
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
        let mut searches = self.searches.lock().expect("lock");
        if let Some(last) = searches.get_mut(&(id.get(), season, number))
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
        let imported =
            self.rows
                .lock()
                .expect("lock")
                .get(&id.get())
                .is_some_and(|(_, episodes)| {
                    episodes
                        .iter()
                        .any(|(e, lib)| *lib && (e.season, e.number) == (season, number))
                });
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

/// Offers `results[(season, number)]` for each query. A torrent link is a number `n`, and its
/// torrent is `hash(n)` with the link's bytes as the file.
#[derive(Clone, Default)]
pub(crate) struct FakeIndexer {
    pub(crate) results: Results,
    pub(crate) queries: Queries,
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
        if self.fail_search {
            return Err(Error::Indexer);
        }
        let results = self.results.lock().expect("lock");
        Ok(results
            .get(&(query.season.get(), query.number.get()))
            .cloned()
            .unwrap_or_default())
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

/// Records every `add` and answers with `result`: `None` is success. `add` stays pending while
/// its hash is in `held`. `progress` answers `listed`, or fails if `progress_down`.
#[derive(Clone, Default)]
pub(crate) struct FakeClient {
    pub(crate) adds: Arc<Mutex<Vec<Torrent>>>,
    pub(crate) result: Arc<Mutex<Option<AddError>>>,
    pub(crate) log: Log,
    pub(crate) held: Arc<Mutex<Vec<InfoHash>>>,
    pub(crate) listed: Arc<Mutex<Vec<(InfoHash, u8)>>>,
    pub(crate) progress_down: Arc<Mutex<bool>>,
    pub(crate) progress_calls: Arc<Mutex<Vec<Vec<InfoHash>>>>,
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
        self.progress_calls
            .lock()
            .expect("lock")
            .push(hashes.to_vec());
        if *self.progress_down.lock().expect("lock") {
            return Err(Error::TorrentClient);
        }
        Ok(self.listed.lock().expect("lock").clone())
    }
    async fn files(&self, _: &InfoHash) -> Result<Vec<DownloadedFile>, Error> {
        Ok(Vec::new())
    }
}
