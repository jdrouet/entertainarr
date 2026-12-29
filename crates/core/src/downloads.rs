//! Searching for Wanted Episodes and sending the chosen Release to the torrent client.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use crate::Error;
use crate::releases::{
    AddError, EpisodeQuery, Indexer, InfoHash, Release, ReleaseRules, ShowName, TorrentClient,
};
use crate::shows::{
    AirDate, Episode, EpisodeNumber, EpisodeStatus, LastSearch, SearchOutcome, SeasonNumber,
    ShowStore, ShowSummary, TmdbId,
};

type Key = (SeasonNumber, EpisodeNumber);
/// An Episode to search, its air date, and whether to search it by number alone.
type Todo = (Key, Option<AirDate>, bool);

/// Whether each season, Specials aside, starts right after the highest number of the one before.
/// False with fewer than two seasons.
fn numbers_run_on(episodes: impl Iterator<Item = Key>) -> bool {
    let mut seasons = BTreeMap::new();
    for (season, number) in episodes.filter(|(season, _)| season.get() != 0) {
        let (first, last) = seasons.entry(season).or_insert((number, number));
        *first = number.min(*first);
        *last = number.max(*last);
    }
    let seasons: Vec<_> = seasons.into_values().collect();
    seasons.len() > 1
        && seasons
            .windows(2)
            .all(|w| w[1].0.get().checked_sub(1) == Some(w[0].1.get()))
}

/// Finds and sends Releases for a Show's Wanted Episodes.
#[derive(Debug)]
pub struct Downloads<S, I, C> {
    store: S,
    indexer: I,
    client: C,
    rules: ReleaseRules,
    now: fn() -> i64,
    searching: Mutex<BTreeMap<TmdbId, BTreeSet<Key>>>,
}

/// Where a Wanted Episode or Movie, or a Left out Episode with a sent Release, stands in its download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Download {
    Searching,
    /// `progress` is a percentage, `None` while the client does not report it.
    Downloading {
        progress: Option<u8>,
    },
    NotFound {
        searched_at: i64,
    },
    Failed {
        searched_at: i64,
    },
    /// The Episode's files could not be imported; `error` says why.
    ImportFailed {
        error: String,
    },
}

/// What a search pass awaits after each search, to space out indexer requests.
pub trait Pause: Send + Sync + 'static {
    fn pause(&self) -> impl Future<Output = ()> + Send;
}

#[derive(Clone, Copy)]
pub(crate) struct NoPause;

impl Pause for NoPause {
    fn pause(&self) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
}

/// Clears a Show's running mark when dropped, even before its task is polled.
struct Running<S, I, C> {
    downloads: Arc<Downloads<S, I, C>>,
    id: TmdbId,
}

impl<S, I, C> Drop for Running<S, I, C> {
    fn drop(&mut self) {
        self.downloads
            .searching
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

impl<S: ShowStore, I: Indexer, C: TorrentClient> Downloads<S, I, C> {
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

    /// Marks the Show's Wanted Episodes without a sent Release as searching and returns the task
    /// that searches them. The caller runs it, and the task ends with the store error that
    /// stopped it, if any. `None` if a search of this Show is already running or no Episode is
    /// searchable.
    ///
    /// # Errors
    /// `UnknownShow` if not subscribed, `Clock` if the clock is out of range, or a store error.
    pub async fn search(
        self: &Arc<Self>,
        id: TmdbId,
    ) -> Result<
        Option<impl Future<Output = Result<(), Error>> + Send + 'static + use<S, I, C>>,
        Error,
    > {
        Ok(self
            .mark(id)
            .await?
            .map(|(running, summary, todo)| async move {
                running.downloads.run(&summary, &todo, &NoPause).await
            }))
    }

    /// Searches each subscribed Show's Wanted Episodes without a sent Release (aired, not in the
    /// library, `NotFound` and `Failed` retried), awaiting `pause` after each Episode search.
    /// Skips a Show already being searched, or unsubscribed during the pass.
    ///
    /// # Errors
    /// A store error, or `Clock` if the clock is out of range.
    pub async fn search_wanted<P: Pause>(self: &Arc<Self>, pause: &P) -> Result<(), Error> {
        for show in self.store.list_shows().await? {
            match self.mark(show.id).await {
                Ok(Some((running, summary, todo))) => {
                    running.downloads.run(&summary, &todo, pause).await?;
                }
                Ok(None) | Err(Error::UnknownShow) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    async fn mark(
        self: &Arc<Self>,
        id: TmdbId,
    ) -> Result<Option<(Running<S, I, C>, ShowSummary, Vec<Todo>)>, Error> {
        let episodes = self
            .store
            .show_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        let wanted = self
            .store
            .wanted_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        let today = AirDate::from_unix_secs((self.now)()).ok_or(Error::Clock)?;
        let searches = self.store.searches(id).await?;
        let run_on = numbers_run_on(episodes.iter().map(|(e, _)| (e.season, e.number)));
        let todo: Vec<_> = episodes
            .into_iter()
            .filter(|(e, in_library)| {
                EpisodeStatus::of(*in_library, e.air_date, today, wanted) == EpisodeStatus::Wanted
                    && !searches.iter().any(|(season, number, last)| {
                        (*season, *number) == (e.season, e.number)
                            && matches!(last.outcome, SearchOutcome::Sent(_))
                    })
            })
            .map(|(e, _)| {
                let by_number = run_on && e.season.get() != 0;
                ((e.season, e.number), e.air_date, by_number)
            })
            .collect();
        let summary = self
            .store
            .list_shows()
            .await?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or(Error::UnknownShow)?;
        if todo.is_empty() {
            return Ok(None);
        }
        {
            let mut searching = self
                .searching
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if searching.contains_key(&id) {
                return Ok(None);
            }
            searching.insert(id, todo.iter().map(|(key, ..)| *key).collect());
        }
        let running = Running {
            downloads: Arc::clone(self),
            id,
        };
        Ok(Some((running, summary, todo)))
    }

    /// Each Episode with its status and, if Wanted, or if Left out with a sent Release, its
    /// download state. Progress comes live from the torrent client, and reads `None` when the
    /// client does not answer.
    ///
    /// # Errors
    /// `UnknownShow` if not subscribed, `Clock` if the clock is out of range, or a store error.
    pub async fn episodes(
        &self,
        id: TmdbId,
    ) -> Result<Vec<(Episode, EpisodeStatus, Option<Download>)>, Error> {
        let now = (self.now)();
        let episodes = self
            .store
            .show_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        let today = AirDate::from_unix_secs(now).ok_or(Error::Clock)?;
        let wanted = self
            .store
            .wanted_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        // Snapshot before reading the store: a run stores each result before unmarking it.
        let running = self
            .searching
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .cloned()
            .unwrap_or_default();
        let searches = self.store.searches(id).await?;
        let mut rows = Vec::new();
        for (e, in_library) in episodes {
            let status = EpisodeStatus::of(in_library, e.air_date, today, wanted);
            let last = searches
                .iter()
                .find(|(season, number, _)| (*season, *number) == (e.season, e.number))
                .map(|(.., last)| last);
            let (download, hash) = match (status, last) {
                (EpisodeStatus::Wanted, _) if running.contains(&(e.season, e.number)) => {
                    (Some(Download::Searching), None)
                }
                (EpisodeStatus::LeftOut, Some(last))
                    if !matches!(last.outcome, SearchOutcome::Sent(_)) =>
                {
                    (None, None)
                }
                (EpisodeStatus::Wanted | EpisodeStatus::LeftOut, Some(last)) => match &last.outcome
                {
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
            rows.push((e, status, download, hash));
        }
        let sent: Vec<InfoHash> = rows.iter().filter_map(|r| r.3.cloned()).collect();
        let progress = if sent.is_empty() {
            Vec::new()
        } else {
            self.client.progress(&sent).await.unwrap_or_default()
        };
        Ok(rows
            .into_iter()
            .map(|(e, status, download, hash)| {
                let download = hash.map_or(download, |hash| {
                    Some(Download::Downloading {
                        progress: progress.iter().find(|(h, _)| h == hash).map(|(_, p)| *p),
                    })
                });
                (e, status, download)
            })
            .collect())
    }

    /// Skips an Episode Left out by the time of its turn. Stops at a store error and returns it.
    /// After an indexer or client failure, the remaining Episodes are stored as `Failed` with no
    /// further indexer or client calls.
    async fn run<P: Pause>(
        &self,
        summary: &ShowSummary,
        todo: &[Todo],
        pause: &P,
    ) -> Result<(), Error> {
        let name = ShowName::new(summary);
        let mut healthy = true;
        for &((season, number), air_date, by_number) in todo {
            let wanted = self.store.wanted_episodes(summary.id).await?;
            let left_out = wanted.is_some_and(|wanted| wanted.leaves_out(air_date));
            if !left_out {
                healthy = if healthy {
                    let healthy = self.send(summary, &name, season, number, by_number).await?;
                    pause.pause().await;
                    healthy
                } else {
                    self.fail(summary.id, season, number)
                        .await
                        .map(|()| false)?
                };
            }
            self.searching
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(summary.id)
                .and_modify(|left| {
                    left.remove(&(season, number));
                });
        }
        Ok(())
    }

    /// Returns whether the ports are still usable for the next Episode.
    async fn send(
        &self,
        summary: &ShowSummary,
        name: &ShowName,
        season: SeasonNumber,
        number: EpisodeNumber,
        by_number: bool,
    ) -> Result<bool, Error> {
        let id = summary.id;
        let query = EpisodeQuery {
            show: id,
            title: &summary.title,
            season,
            number,
            by_number,
        };
        let Ok(releases) = self.indexer.search(&query).await else {
            return self.fail(id, season, number).await.map(|()| false);
        };
        let ranked = if by_number {
            self.rules.rank_by_number(name, season, number, &releases)
        } else {
            self.rules.rank(name, season, number, &releases)
        };
        let key = EpisodeKey {
            show: id,
            season,
            number,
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

    async fn fail(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
    ) -> Result<(), Error> {
        let key = EpisodeKey {
            show: id,
            season,
            number,
        };
        record_failure(&self.store, self.now, key).await
    }
}

/// How the store records a search and the claim for one downloadable item.
pub(crate) trait DownloadKey<S>: Copy + Send + Sync {
    fn record(
        self,
        store: &S,
        search: &LastSearch,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    fn claim(
        self,
        store: &S,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    fn release(
        self,
        store: &S,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct EpisodeKey {
    pub(crate) show: TmdbId,
    pub(crate) season: SeasonNumber,
    pub(crate) number: EpisodeNumber,
}

impl<S: ShowStore> DownloadKey<S> for EpisodeKey {
    fn record(
        self,
        store: &S,
        search: &LastSearch,
    ) -> impl Future<Output = Result<(), Error>> + Send {
        store.record_search(self.show, self.season, self.number, search)
    }

    fn claim(
        self,
        store: &S,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send {
        store.claim_download(self.show, self.season, self.number, hash, at)
    }

    fn release(
        self,
        store: &S,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send {
        store.release_download(self.show, self.season, self.number, hash, at)
    }
}

/// Sends the first of the ranked Releases, or records `NotFound` if there is none. Returns
/// whether the ports are still usable for the next item.
pub(crate) async fn send_release<S, K: DownloadKey<S>>(
    store: &S,
    indexer: &impl Indexer,
    client: &impl TorrentClient,
    now: fn() -> i64,
    key: K,
    releases: &[&Release],
) -> Result<bool, Error> {
    let Some(release) = releases.first() else {
        let search = LastSearch {
            at: now(),
            outcome: SearchOutcome::NotFound,
            import_error: None,
        };
        return key.record(store, &search).await.map(|()| true);
    };
    let Ok(torrent) = indexer.torrent(&release.link).await else {
        return record_failure(store, now, key).await.map(|()| false);
    };
    if !key.claim(store, &torrent.hash, now()).await? {
        return Ok(true);
    }
    match client.add(&torrent).await {
        Ok(()) => Ok(true),
        Err(AddError::Rejected) => key
            .release(store, &torrent.hash, now())
            .await
            .map(|()| false),
        // The torrent may be in the client, so the claim stays.
        Err(AddError::Unknown) => Ok(false),
    }
}

pub(crate) async fn record_failure<S, K: DownloadKey<S>>(
    store: &S,
    now: fn() -> i64,
    key: K,
) -> Result<(), Error> {
    let search = LastSearch {
        at: now(),
        outcome: SearchOutcome::Failed,
        import_error: None,
    };
    key.record(store, &search).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
    use std::task::{Context, Waker};

    use crate::block_on;
    use crate::fakes::{
        FakeClient, FakeFolders, FakeIndexer, FakeMetadata, FakeStore, admin, hash,
    };
    use crate::{
        ConfirmFolder, CountryCode, DownloadLink, Episode, LibraryScan, Release, Show, ShowFolder,
        TvdbId,
    };

    const NOW: i64 = 1_718_452_800;

    fn now() -> i64 {
        NOW
    }

    fn show_id() -> TmdbId {
        TmdbId::new(7).expect("id")
    }

    fn key(season: u16, number: u16) -> Key {
        (SeasonNumber::new(season), EpisodeNumber::new(number))
    }

    fn summary(title: &str) -> ShowSummary {
        summary_of(7, title)
    }

    fn summary_of(id: u32, title: &str) -> ShowSummary {
        ShowSummary {
            id: TmdbId::new(id).expect("id"),
            title: title.to_owned(),
            first_air_date: None,
            poster_url: None,
            origin_country: None,
        }
    }

    fn episode(number: u16, air_date: Option<&str>) -> (Episode, bool) {
        let episode = Episode {
            season: SeasonNumber::new(1),
            number: EpisodeNumber::new(number),
            title: format!("E{number}"),
            air_date: air_date.map(|d| AirDate::parse(d).expect("date")),
        };
        (episode, false)
    }

    fn release(title: &str, link: &str, seeders: u32) -> Release {
        Release {
            title: title.to_owned(),
            size: 1_000_000_000,
            seeders,
            link: DownloadLink::new(link),
        }
    }

    type Fixture = Arc<Downloads<FakeStore, FakeIndexer, FakeClient>>;

    struct Rig {
        downloads: Fixture,
        store: FakeStore,
        indexer: FakeIndexer,
        client: FakeClient,
    }

    fn rig_with(store: FakeStore, indexer: FakeIndexer, episodes: Vec<(Episode, bool)>) -> Rig {
        store
            .rows
            .lock()
            .expect("lock")
            .insert(7, (summary("Breaking Bad"), episodes));
        let client = FakeClient {
            log: Arc::clone(&store.log),
            ..FakeClient::default()
        };
        let downloads = Arc::new(Downloads::new(
            store.clone(),
            indexer.clone(),
            client.clone(),
            ReleaseRules::default(),
            now,
        ));
        Rig {
            downloads,
            store,
            indexer,
            client,
        }
    }

    /// Two Wanted Episodes, S01E01 and S01E02.
    fn two_wanted() -> Vec<(Episode, bool)> {
        vec![
            episode(1, Some("2024-06-01")),
            episode(2, Some("2024-06-01")),
        ]
    }

    fn rig() -> Rig {
        rig_with(FakeStore::default(), FakeIndexer::default(), two_wanted())
    }

    fn offer(rig: &Rig, number: u16, releases: Vec<Release>) {
        rig.indexer
            .results
            .lock()
            .expect("lock")
            .insert((1, number), releases);
    }

    /// One 1080p Release per Episode: link 1 for S01E01, link 2 for S01E02.
    fn offer_both(rig: &Rig) {
        offer(
            rig,
            1,
            vec![release("Breaking.Bad.S01E01.1080p.WEB", "1", 5)],
        );
        offer(
            rig,
            2,
            vec![release("Breaking.Bad.S01E02.1080p.WEB", "2", 5)],
        );
    }

    fn run(downloads: &Fixture) {
        let task = block_on(downloads.search(show_id()))
            .expect("search")
            .expect("started");
        block_on(task).expect("run");
    }

    fn last(store: &FakeStore, season: u16, number: u16) -> Option<LastSearch> {
        let (season, number) = key(season, number);
        store
            .searches
            .lock()
            .expect("lock")
            .get(&(7, season, number))
            .cloned()
    }

    fn at_now(outcome: SearchOutcome) -> LastSearch {
        LastSearch {
            at: NOW,
            outcome,
            import_error: None,
        }
    }

    fn added(rig: &Rig) -> Vec<InfoHash> {
        let adds = rig.client.adds.lock().expect("lock");
        adds.iter().map(|t| t.hash.clone()).collect()
    }

    fn queried(rig: &Rig) -> Vec<(u16, u16)> {
        let queries = rig.indexer.queries.lock().expect("lock");
        queries.iter().map(|q| (q.2.get(), q.3.get())).collect()
    }

    fn log(rig: &Rig) -> Vec<&'static str> {
        rig.store.log.lock().expect("lock").clone()
    }

    #[test]
    fn search_sends_the_chosen_release_for_each_wanted_episode() {
        let rig = rig();
        offer(
            &rig,
            1,
            vec![
                release("Breaking.Bad.S01E01.1080p.WEB", "1", 1),
                release("Breaking.Bad.S01E01.1080p.BluRay", "2", 9),
            ],
        );
        offer(
            &rig,
            2,
            vec![
                release("Breaking.Bad.S01E02.1080p.WEB", "3", 1),
                release("Breaking.Bad.S01E02.1080p.BluRay", "4", 9),
            ],
        );
        run(&rig.downloads);
        assert_eq!(added(&rig), [hash(2), hash(4)]);
        assert_eq!(
            last(&rig.store, 1, 1),
            Some(at_now(SearchOutcome::Sent(hash(2))))
        );
        assert_eq!(
            last(&rig.store, 1, 2),
            Some(at_now(SearchOutcome::Sent(hash(4))))
        );
    }

    #[test]
    fn query_carries_the_show_id_title_season_and_episode() {
        let rig = rig();
        run(&rig.downloads);
        let queries = rig.indexer.queries.lock().expect("lock").clone();
        let expected: Vec<_> = [1, 2]
            .map(|n| {
                (
                    show_id(),
                    "Breaking Bad".to_owned(),
                    key(1, n).0,
                    key(1, n).1,
                )
            })
            .into();
        assert_eq!(queries, expected);
    }

    #[test]
    fn no_matching_release_is_stored_as_not_found() {
        let rig = rig();
        run(&rig.downloads);
        assert_eq!(
            last(&rig.store, 1, 1),
            Some(at_now(SearchOutcome::NotFound))
        );
        assert_eq!(
            last(&rig.store, 1, 2),
            Some(at_now(SearchOutcome::NotFound))
        );
        assert_eq!(added(&rig), Vec::new());
    }

    #[test]
    fn episode_with_a_download_is_not_searched_again() {
        let rig = rig();
        offer_both(&rig);
        let sent = LastSearch {
            at: NOW,
            outcome: SearchOutcome::Sent(hash(9)),
            import_error: None,
        };
        rig.store
            .searches
            .lock()
            .expect("lock")
            .insert((7, key(1, 1).0, key(1, 1).1), sent);
        run(&rig.downloads);
        assert_eq!(queried(&rig), [(1, 2)]);
        assert_eq!(added(&rig), [hash(2)]);
    }

    #[test]
    fn only_wanted_episodes_are_searched() {
        let mut in_library = episode(1, Some("2024-06-01"));
        in_library.1 = true;
        let episodes = vec![
            in_library,
            episode(2, Some("2030-01-01")),
            episode(3, None),
            episode(4, Some("2024-06-15")),
        ];
        let rig = rig_with(FakeStore::default(), FakeIndexer::default(), episodes);
        run(&rig.downloads);
        assert_eq!(queried(&rig), [(1, 4)]);
    }

    #[test]
    fn indexer_failure_fails_this_and_the_remaining_episodes() {
        let indexer = FakeIndexer {
            fail_search: true,
            ..FakeIndexer::default()
        };
        let rig = rig_with(FakeStore::default(), indexer, two_wanted());
        run(&rig.downloads);
        assert_eq!(queried(&rig), [(1, 1)]);
        assert_eq!(last(&rig.store, 1, 1), Some(at_now(SearchOutcome::Failed)));
        assert_eq!(last(&rig.store, 1, 2), Some(at_now(SearchOutcome::Failed)));
        assert_eq!(log(&rig), Vec::<&str>::new());
    }

    #[test]
    fn failed_fetch_fails_this_and_the_remaining_episodes() {
        let indexer = FakeIndexer {
            fail_torrent: true,
            ..FakeIndexer::default()
        };
        let rig = rig_with(FakeStore::default(), indexer, two_wanted());
        offer_both(&rig);
        run(&rig.downloads);
        assert_eq!(*rig.indexer.fetched.lock().expect("lock"), ["1"]);
        assert_eq!(queried(&rig), [(1, 1)]);
        assert_eq!(last(&rig.store, 1, 1), Some(at_now(SearchOutcome::Failed)));
        assert_eq!(last(&rig.store, 1, 2), Some(at_now(SearchOutcome::Failed)));
        assert_eq!(log(&rig), Vec::<&str>::new());
    }

    #[test]
    fn failed_add_releases_the_claim_and_stores_failed() {
        let rig = rig();
        offer_both(&rig);
        *rig.client.result.lock().expect("lock") = Some(AddError::Rejected);
        run(&rig.downloads);
        assert_eq!(last(&rig.store, 1, 1), Some(at_now(SearchOutcome::Failed)));
        assert_eq!(last(&rig.store, 1, 2), Some(at_now(SearchOutcome::Failed)));
        assert_eq!(added(&rig), [hash(1)]);
        *rig.client.result.lock().expect("lock") = None;
        run(&rig.downloads);
        assert_eq!(added(&rig), [hash(1), hash(1), hash(2)]);
        assert_eq!(
            last(&rig.store, 1, 1),
            Some(at_now(SearchOutcome::Sent(hash(1))))
        );
    }

    #[test]
    fn unknown_add_keeps_the_claim_and_sends_no_second_add() {
        let rig = rig();
        offer_both(&rig);
        *rig.client.result.lock().expect("lock") = Some(AddError::Unknown);
        run(&rig.downloads);
        assert_eq!(
            last(&rig.store, 1, 1),
            Some(at_now(SearchOutcome::Sent(hash(1))))
        );
        assert_eq!(last(&rig.store, 1, 2), Some(at_now(SearchOutcome::Failed)));
        *rig.client.result.lock().expect("lock") = None;
        run(&rig.downloads);
        assert_eq!(added(&rig), [hash(1), hash(2)]);
    }

    #[test]
    fn store_failure_ends_the_task_with_its_error() {
        let store = FakeStore {
            fail_records: true,
            ..FakeStore::default()
        };
        let rig = rig_with(store, FakeIndexer::default(), two_wanted());
        let task = block_on(rig.downloads.search(show_id()))
            .expect("search")
            .expect("started");
        assert!(matches!(block_on(task), Err(Error::Store)));
    }

    #[test]
    fn claim_happens_before_add() {
        let rig = rig();
        offer_both(&rig);
        run(&rig.downloads);
        assert_eq!(log(&rig), ["claim", "add", "claim", "add"]);
    }

    #[test]
    fn lost_claim_sends_nothing() {
        let store = FakeStore {
            lose_claims: true,
            ..FakeStore::default()
        };
        let rig = rig_with(store, FakeIndexer::default(), two_wanted());
        offer_both(&rig);
        run(&rig.downloads);
        assert_eq!(log(&rig), ["claim", "claim"]);
        assert_eq!(added(&rig), Vec::new());
    }

    #[test]
    fn episode_filed_during_its_search_is_not_sent() {
        let rig = rig();
        offer_both(&rig);
        let task = block_on(rig.downloads.search(show_id()))
            .expect("search")
            .expect("started");
        rig.store
            .rows
            .lock()
            .expect("lock")
            .get_mut(&7)
            .expect("show")
            .1[0]
            .1 = true;
        block_on(task).expect("run");
        assert_eq!(added(&rig), [hash(2)]);
        assert_eq!(log(&rig), ["claim", "claim", "add"]);
    }

    #[test]
    fn confirmed_episode_is_not_sent_by_a_running_search() {
        let rig = rig();
        offer_both(&rig);
        let task = block_on(rig.downloads.search(show_id()))
            .expect("search")
            .expect("started");
        let show = Show {
            summary: summary("Breaking Bad"),
            episodes: two_wanted().into_iter().map(|(e, _)| e).collect(),
        };
        let metadata = FakeMetadata {
            shows: Arc::new(Mutex::new(vec![show])),
            tvdb: BTreeMap::from([(80, 7)]),
            ..FakeMetadata::default()
        };
        let folder = ShowFolder {
            files: vec!["S01E01.mkv".into()],
            tvdb_id: TvdbId::new(80),
        };
        let folders = FakeFolders {
            rows: vec![("bb".into(), Ok(folder))],
            ..FakeFolders::default()
        };
        let scan = LibraryScan::new(metadata, rig.store.clone(), folders, "/tv".into(), now);
        let request = ConfirmFolder {
            folder: "bb",
            files_seen: 1,
            show: show_id(),
            picked: false,
            new_episodes_only: None,
            suggestions: None,
            accept_suggestions: None,
        };
        block_on(scan.confirm(&admin(), &request)).expect("confirm");
        block_on(task).expect("run");
        assert_eq!(added(&rig), [hash(2)]);
    }

    #[test]
    fn two_runners_sharing_a_store_send_one_add_per_episode() {
        let a = rig();
        offer_both(&a);
        let b = Arc::new(Downloads::new(
            a.store.clone(),
            a.indexer.clone(),
            a.client.clone(),
            ReleaseRules::default(),
            now,
        ));
        let task_a = block_on(a.downloads.search(show_id()))
            .expect("search")
            .expect("started");
        let task_b = block_on(b.search(show_id()))
            .expect("search")
            .expect("started");
        block_on(task_a).expect("run a");
        block_on(task_b).expect("run b");
        assert_eq!(added(&a), [hash(1), hash(2)]);
    }

    #[test]
    fn second_search_while_one_runs_starts_nothing() {
        let rig = rig();
        let first = block_on(rig.downloads.search(show_id())).expect("search");
        assert!(first.is_some());
        let second = block_on(rig.downloads.search(show_id())).expect("search");
        assert!(second.is_none());
        block_on(first.expect("started")).expect("run");
        let third = block_on(rig.downloads.search(show_id())).expect("search");
        assert!(third.is_some());
    }

    #[test]
    fn dropped_search_clears_the_running_mark() {
        let rig = rig();
        let task = block_on(rig.downloads.search(show_id())).expect("search");
        drop(task);
        let again = block_on(rig.downloads.search(show_id())).expect("search");
        assert!(again.is_some());
    }

    #[test]
    fn search_of_an_unknown_show_is_an_error() {
        let rig = rig();
        let unknown = TmdbId::new(9).expect("id");
        assert!(matches!(
            block_on(rig.downloads.search(unknown)),
            Err(Error::UnknownShow)
        ));
    }

    #[test]
    fn show_with_nothing_to_search_starts_nothing() {
        let mut in_library = episode(1, Some("2024-06-01"));
        in_library.1 = true;
        let rig = rig_with(
            FakeStore::default(),
            FakeIndexer::default(),
            vec![in_library],
        );
        let task = block_on(rig.downloads.search(show_id())).expect("search");
        assert!(task.is_none());
    }

    #[test]
    fn only_the_chosen_release_is_fetched() {
        let rig = rig();
        offer(
            &rig,
            1,
            vec![
                release("Breaking.Bad.S01E01.1080p.WEB", "1", 1),
                release("Breaking.Bad.S01E01.1080p.BluRay", "2", 9),
                release("Breaking.Bad.S01E01.720p.WEB", "3", 20),
            ],
        );
        run(&rig.downloads);
        assert_eq!(*rig.indexer.fetched.lock().expect("lock"), ["2"]);
    }

    #[test]
    fn fetched_hash_is_claimed_and_that_torrent_added() {
        let rig = rig();
        offer(
            &rig,
            1,
            vec![release("Breaking.Bad.S01E01.1080p.WEB", "5", 1)],
        );
        run(&rig.downloads);
        assert_eq!(
            last(&rig.store, 1, 1),
            Some(at_now(SearchOutcome::Sent(hash(5))))
        );
        let adds = rig.client.adds.lock().expect("lock").clone();
        let expected = crate::Torrent {
            hash: hash(5),
            source: crate::TorrentSource::File(b"5".to_vec()),
        };
        assert_eq!(adds, [expected]);
    }

    #[test]
    fn release_of_another_show_is_never_sent() {
        let rig = rig();
        let mut office = summary("The Office");
        office.origin_country = CountryCode::parse("US");
        let episodes = vec![episode(1, Some("2024-06-01"))];
        rig.store
            .rows
            .lock()
            .expect("lock")
            .insert(7, (office, episodes));
        offer(
            &rig,
            1,
            vec![release("The.Office.UK.S01E01.1080p.WEB", "1", 5)],
        );
        run(&rig.downloads);
        assert_eq!(
            last(&rig.store, 1, 1),
            Some(at_now(SearchOutcome::NotFound))
        );
        assert!(rig.indexer.fetched.lock().expect("lock").is_empty());
    }

    fn store_search(rig: &Rig, number: u16, outcome: SearchOutcome) {
        let (season, number) = key(1, number);
        let search = LastSearch {
            at: 10,
            outcome,
            import_error: None,
        };
        let mut searches = rig.store.searches.lock().expect("lock");
        searches.insert((7, season, number), search);
    }

    fn states(rig: &Rig) -> Vec<Option<Download>> {
        let episodes = block_on(rig.downloads.episodes(show_id())).expect("episodes");
        episodes
            .into_iter()
            .map(|(.., download)| download)
            .collect()
    }

    fn progress_calls(rig: &Rig) -> Vec<Vec<InfoHash>> {
        rig.client.progress_calls.lock().expect("lock").clone()
    }

    fn downloading(progress: Option<u8>) -> Download {
        Download::Downloading { progress }
    }

    #[test]
    fn wanted_episodes_show_their_last_search() {
        let episodes = vec![
            episode(1, Some("2024-06-01")),
            episode(2, Some("2024-06-01")),
            episode(3, Some("2024-06-01")),
        ];
        let rig = rig_with(FakeStore::default(), FakeIndexer::default(), episodes);
        store_search(&rig, 1, SearchOutcome::NotFound);
        store_search(&rig, 2, SearchOutcome::Failed);
        assert_eq!(
            states(&rig),
            [
                Some(Download::NotFound { searched_at: 10 }),
                Some(Download::Failed { searched_at: 10 }),
                None
            ]
        );
    }

    #[test]
    fn running_search_shows_searching_until_each_result_is_stored() {
        let rig = rig();
        offer_both(&rig);
        rig.client.held.lock().expect("lock").push(hash(2));
        let task = block_on(rig.downloads.search(show_id()))
            .expect("search")
            .expect("started");
        let mut task = Box::pin(task);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
        assert_eq!(
            states(&rig),
            [Some(downloading(None)), Some(Download::Searching)]
        );
        rig.client.held.lock().expect("lock").clear();
        assert!(task.as_mut().poll(&mut cx).is_ready());
        assert_eq!(
            states(&rig),
            [Some(downloading(None)), Some(downloading(None))]
        );
    }

    #[test]
    fn sent_episode_shows_client_progress() {
        let rig = rig();
        store_search(&rig, 1, SearchOutcome::Sent(hash(1)));
        *rig.client.listed.lock().expect("lock") = vec![(hash(1), 42)];
        assert_eq!(states(&rig), [Some(downloading(Some(42))), None]);
        assert_eq!(progress_calls(&rig), [[hash(1)]]);
    }

    #[test]
    fn client_down_or_unknown_hash_shows_downloading_without_progress() {
        let rig = rig();
        store_search(&rig, 1, SearchOutcome::Sent(hash(1)));
        store_search(&rig, 2, SearchOutcome::Sent(hash(2)));
        *rig.client.listed.lock().expect("lock") = vec![(hash(1), 10)];
        *rig.client.progress_down.lock().expect("lock") = true;
        assert_eq!(
            states(&rig),
            [Some(downloading(None)), Some(downloading(None))]
        );
        *rig.client.progress_down.lock().expect("lock") = false;
        assert_eq!(
            states(&rig),
            [Some(downloading(Some(10))), Some(downloading(None))]
        );
    }

    #[test]
    fn no_download_means_no_client_call() {
        let rig = rig();
        store_search(&rig, 1, SearchOutcome::NotFound);
        assert_eq!(states(&rig).len(), 2);
        assert_eq!(progress_calls(&rig), Vec::<Vec<InfoHash>>::new());
    }

    #[test]
    fn download_state_is_only_on_wanted_episodes() {
        let mut in_library = episode(1, Some("2024-06-01"));
        in_library.1 = true;
        let episodes = vec![
            in_library,
            episode(2, Some("2030-01-01")),
            episode(3, Some("2024-06-01")),
        ];
        let rig = rig_with(FakeStore::default(), FakeIndexer::default(), episodes);
        store_search(&rig, 1, SearchOutcome::Sent(hash(1)));
        store_search(&rig, 2, SearchOutcome::NotFound);
        store_search(&rig, 3, SearchOutcome::Sent(hash(3)));
        let rows = block_on(rig.downloads.episodes(show_id())).expect("episodes");
        let statuses: Vec<_> = rows.iter().map(|r| r.1).collect();
        assert_eq!(
            statuses,
            [
                EpisodeStatus::Library,
                EpisodeStatus::NotAired,
                EpisodeStatus::Wanted
            ]
        );
        assert_eq!(
            rows.iter().map(|r| r.2.clone()).collect::<Vec<_>>(),
            [None, None, Some(downloading(None))]
        );
        assert_eq!(progress_calls(&rig), [[hash(3)]]);
    }

    fn claim(rig: &Rig, number: u16, n: u32) {
        let (season, number) = key(1, number);
        let claimed = block_on(
            rig.store
                .claim_download(show_id(), season, number, &hash(n), NOW),
        )
        .expect("claim");
        assert!(claimed);
    }

    fn fail_import(rig: &Rig, number: u16, n: u32, error: &str) {
        let (season, number) = key(1, number);
        block_on(
            rig.store
                .record_import_failure(show_id(), season, number, &hash(n), error),
        )
        .expect("failure");
    }

    fn import_failed(error: &str) -> Download {
        Download::ImportFailed {
            error: error.to_owned(),
        }
    }

    #[test]
    fn failed_import_shows_its_error_on_the_wanted_episode() {
        let rig = rig();
        claim(&rig, 1, 1);
        fail_import(&rig, 1, 1, "disk full");
        *rig.client.listed.lock().expect("lock") = vec![(hash(1), 42)];
        assert_eq!(states(&rig), [Some(import_failed("disk full")), None]);
        assert_eq!(progress_calls(&rig), Vec::<Vec<InfoHash>>::new());
    }

    #[test]
    fn failed_claim_replaced_by_a_new_claim_shows_the_new_state() {
        let rig = rig();
        claim(&rig, 1, 1);
        fail_import(&rig, 1, 1, "disk full");
        let (season, number) = key(1, 1);
        block_on(
            rig.store
                .release_download(show_id(), season, number, &hash(1), NOW),
        )
        .expect("release");
        claim(&rig, 1, 2);
        *rig.client.listed.lock().expect("lock") = vec![(hash(2), 42)];
        assert_eq!(states(&rig), [Some(downloading(Some(42))), None]);
    }

    #[test]
    fn library_episode_with_a_leftover_import_error_shows_no_download() {
        let rig = rig();
        claim(&rig, 1, 1);
        fail_import(&rig, 1, 1, "disk full");
        rig.store
            .rows
            .lock()
            .expect("lock")
            .entry(7)
            .and_modify(|(_, episodes)| {
                episodes[0].1 = true;
            });
        assert_eq!(states(&rig), [None, None]);
    }

    #[test]
    fn running_search_shows_searching_over_a_stored_import_error() {
        let rig = rig();
        offer_both(&rig);
        rig.client.held.lock().expect("lock").push(hash(1));
        let task = block_on(rig.downloads.search(show_id()))
            .expect("search")
            .expect("started");
        let mut task = Box::pin(task);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
        fail_import(&rig, 1, 1, "disk full");
        assert_eq!(
            states(&rig),
            [Some(Download::Searching), Some(Download::Searching)]
        );
    }

    #[test]
    fn import_error_of_another_episode_is_not_shown() {
        let rig = rig();
        claim(&rig, 1, 1);
        claim(&rig, 2, 2);
        fail_import(&rig, 2, 2, "disk full");
        *rig.client.listed.lock().expect("lock") = vec![(hash(1), 7)];
        assert_eq!(
            states(&rig),
            [Some(downloading(Some(7))), Some(import_failed("disk full"))]
        );
    }

    #[test]
    fn import_error_on_a_search_that_sent_nothing_is_not_shown() {
        let rig = rig();
        for (number, outcome) in [(1, SearchOutcome::Failed), (2, SearchOutcome::NotFound)] {
            let (season, number) = key(1, number);
            let search = LastSearch {
                at: 10,
                outcome,
                import_error: Some("disk full".to_owned()),
            };
            block_on(rig.store.record_search(show_id(), season, number, &search)).expect("record");
        }
        assert_eq!(
            states(&rig),
            [
                Some(Download::Failed { searched_at: 10 }),
                Some(Download::NotFound { searched_at: 10 })
            ]
        );
    }

    #[test]
    fn one_episode_list_reads_the_clock_once() {
        static READS: AtomicUsize = AtomicUsize::new(0);
        fn counted() -> i64 {
            READS.fetch_add(1, Ordering::SeqCst);
            NOW
        }
        let rig = rig();
        store_search(&rig, 1, SearchOutcome::Sent(hash(1)));
        let downloads = Downloads::new(
            rig.store.clone(),
            rig.indexer.clone(),
            rig.client.clone(),
            ReleaseRules::default(),
            counted,
        );
        block_on(downloads.episodes(show_id())).expect("episodes");
        assert_eq!(READS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn clock_out_of_range_is_an_error() {
        fn broken() -> i64 {
            i64::MAX
        }
        let rig = rig();
        let downloads = Downloads::new(
            rig.store.clone(),
            rig.indexer.clone(),
            rig.client.clone(),
            ReleaseRules::default(),
            broken,
        );
        assert!(matches!(
            block_on(downloads.episodes(show_id())),
            Err(Error::Clock)
        ));
    }

    #[test]
    fn episodes_read_the_clock_before_the_show() {
        static CLOCK: AtomicI64 = AtomicI64::new(NOW);
        let rig = rig();
        let store = FakeStore {
            on_read: Some(|| CLOCK.store(i64::MAX, Ordering::SeqCst)),
            ..rig.store.clone()
        };
        let downloads = Downloads::new(
            store,
            rig.indexer.clone(),
            rig.client.clone(),
            ReleaseRules::default(),
            || CLOCK.load(Ordering::SeqCst),
        );
        block_on(downloads.episodes(show_id())).expect("episodes");
    }

    #[test]
    fn episodes_of_an_unknown_show_is_an_error() {
        let rig = rig();
        let unknown = TmdbId::new(9).expect("id");
        assert!(matches!(
            block_on(rig.downloads.episodes(unknown)),
            Err(Error::UnknownShow)
        ));
        let broken = Downloads::new(
            rig.store.clone(),
            rig.indexer.clone(),
            rig.client.clone(),
            ReleaseRules::default(),
            || i64::MAX,
        );
        assert!(matches!(
            block_on(broken.episodes(unknown)),
            Err(Error::UnknownShow)
        ));
    }

    fn add_show(rig: &Rig, id: u32, title: &str, episodes: Vec<(Episode, bool)>) {
        rig.store
            .rows
            .lock()
            .expect("lock")
            .insert(id, (summary_of(id, title), episodes));
    }

    fn search_wanted(rig: &Rig) -> Result<(), Error> {
        block_on(rig.downloads.search_wanted(&NoPause))
    }

    fn queried_shows(rig: &Rig) -> Vec<u32> {
        let queries = rig.indexer.queries.lock().expect("lock");
        queries.iter().map(|q| q.0.get()).collect()
    }

    /// Records how many indexer queries had run at each pause.
    struct FakePause {
        indexer: FakeIndexer,
        seen: Mutex<Vec<usize>>,
    }

    impl Pause for FakePause {
        fn pause(&self) -> impl Future<Output = ()> + Send {
            let count = self.indexer.queries.lock().expect("lock").len();
            self.seen.lock().expect("lock").push(count);
            std::future::ready(())
        }
    }

    #[test]
    fn periodic_search_searches_episodes_that_have_aired_since() {
        let episodes = vec![
            episode(3, Some("2024-06-15")),
            episode(4, Some("2024-06-16")),
        ];
        let rig = rig_with(FakeStore::default(), FakeIndexer::default(), episodes);
        search_wanted(&rig).expect("pass");
        assert_eq!(queried(&rig), [(1, 3)]);
    }

    #[test]
    fn periodic_search_retries_not_found_and_failed_episodes() {
        let rig = rig();
        offer_both(&rig);
        store_search(&rig, 1, SearchOutcome::NotFound);
        store_search(&rig, 2, SearchOutcome::Failed);
        search_wanted(&rig).expect("pass");
        assert_eq!(queried(&rig), [(1, 1), (1, 2)]);
        assert_eq!(
            last(&rig.store, 1, 1),
            Some(at_now(SearchOutcome::Sent(hash(1))))
        );
        assert_eq!(
            last(&rig.store, 1, 2),
            Some(at_now(SearchOutcome::Sent(hash(2))))
        );
        assert_eq!(added(&rig), [hash(1), hash(2)]);
    }

    #[test]
    fn periodic_search_skips_sent_and_library_episodes() {
        let indexer = FakeIndexer {
            fail_search: true,
            ..FakeIndexer::default()
        };
        let mut in_library = episode(2, Some("2024-06-01"));
        in_library.1 = true;
        let episodes = vec![episode(1, Some("2024-06-01")), in_library];
        let rig = rig_with(FakeStore::default(), indexer, episodes);
        store_search(&rig, 1, SearchOutcome::Sent(hash(1)));
        search_wanted(&rig).expect("pass");
        assert_eq!(queried(&rig), Vec::new());
        assert_eq!(
            last(&rig.store, 1, 1),
            Some(LastSearch {
                at: 10,
                outcome: SearchOutcome::Sent(hash(1)),
                import_error: None,
            })
        );
        assert_eq!(last(&rig.store, 1, 2), None);
    }

    #[test]
    fn periodic_search_pauses_after_every_episode_search() {
        let rig = rig();
        add_show(&rig, 8, "Dexter", vec![episode(1, Some("2024-06-01"))]);
        let pause = FakePause {
            indexer: rig.indexer.clone(),
            seen: Mutex::default(),
        };
        block_on(rig.downloads.search_wanted(&pause)).expect("pass");
        assert_eq!(*pause.seen.lock().expect("lock"), [1, 2, 3]);
    }

    #[test]
    fn periodic_search_skips_a_show_already_being_searched() {
        let rig = rig();
        add_show(&rig, 8, "Dexter", vec![episode(1, Some("2024-06-01"))]);
        let held = block_on(rig.downloads.search(show_id()))
            .expect("search")
            .expect("started");
        search_wanted(&rig).expect("pass");
        assert_eq!(queried_shows(&rig), [8]);
        block_on(held).expect("run");
        assert_eq!(queried_shows(&rig), [8, 7, 7]);
    }

    #[test]
    fn periodic_search_skips_a_show_unsubscribed_mid_pass() {
        let store = FakeStore {
            ghosts: vec![summary_of(5, "Aaa")],
            ..FakeStore::default()
        };
        let rig = rig_with(store, FakeIndexer::default(), two_wanted());
        search_wanted(&rig).expect("pass");
        assert_eq!(queried(&rig), [(1, 1), (1, 2)]);
    }

    #[test]
    fn periodic_search_store_failure_reaches_the_caller() {
        let store = FakeStore {
            fail_records: true,
            ..FakeStore::default()
        };
        let rig = rig_with(store, FakeIndexer::default(), two_wanted());
        add_show(&rig, 8, "Dexter", vec![episode(1, Some("2024-06-01"))]);
        assert!(matches!(search_wanted(&rig), Err(Error::Store)));
        assert_eq!(queried_shows(&rig), [7]);
    }

    fn leave_out_before(rig: &Rig, date: &str) {
        let date = AirDate::parse(date).expect("date");
        rig.store.wanted_from.lock().expect("lock").insert(7, date);
    }

    #[test]
    fn left_out_episodes_are_not_searched() {
        let episodes = vec![
            episode(1, Some("2024-06-01")),
            episode(2, Some("2024-06-15")),
        ];
        let rig = rig_with(FakeStore::default(), FakeIndexer::default(), episodes);
        leave_out_before(&rig, "2024-06-15");
        run(&rig.downloads);
        search_wanted(&rig).expect("pass");
        assert_eq!(queried(&rig), [(1, 2), (1, 2)]);
    }

    #[test]
    fn a_show_with_only_left_out_episodes_starts_no_search() {
        let rig = rig();
        leave_out_before(&rig, "2024-06-15");
        let task = block_on(rig.downloads.search(show_id())).expect("search");
        assert!(task.is_none(), "a search started");
    }

    #[test]
    fn left_out_episode_shows_only_a_sent_download() {
        let episodes = (1..=4).map(|n| episode(n, Some("2024-06-01"))).collect();
        let rig = rig_with(FakeStore::default(), FakeIndexer::default(), episodes);
        claim(&rig, 1, 1);
        claim(&rig, 2, 2);
        fail_import(&rig, 2, 2, "disk full");
        store_search(&rig, 3, SearchOutcome::NotFound);
        store_search(&rig, 4, SearchOutcome::Failed);
        *rig.client.listed.lock().expect("lock") = vec![(hash(1), 42)];
        leave_out_before(&rig, "2024-06-15");
        let rows = block_on(rig.downloads.episodes(show_id())).expect("episodes");
        let rows: Vec<_> = rows.into_iter().map(|r| (r.1, r.2)).collect();
        assert_eq!(
            rows,
            [
                Some(downloading(Some(42))),
                Some(import_failed("disk full")),
                None,
                None
            ]
            .map(|download| (EpisodeStatus::LeftOut, download))
        );
    }

    #[test]
    fn episode_whose_lost_download_was_released_is_not_searched() {
        let episodes = vec![episode(1, Some("2024-06-01"))];
        let rig = rig_with(FakeStore::default(), FakeIndexer::default(), episodes);
        let (season, number) = key(1, 1);
        let released = LastSearch {
            at: 3600,
            outcome: SearchOutcome::Failed,
            import_error: None,
        };
        block_on(
            rig.store
                .record_search(show_id(), season, number, &released),
        )
        .expect("record");
        leave_out_before(&rig, "2024-06-15");
        let rows = block_on(rig.downloads.episodes(show_id())).expect("episodes");
        let rows: Vec<_> = rows.into_iter().map(|r| (r.1, r.2)).collect();
        assert_eq!(rows, [(EpisodeStatus::LeftOut, None)]);
        search_wanted(&rig).expect("pass");
        assert_eq!(queried(&rig), Vec::new());
    }

    /// Switches the Show while E1's add is held, then lets the search finish.
    fn switch_during_a_search() -> Rig {
        let rig = rig();
        offer_both(&rig);
        rig.client.held.lock().expect("lock").push(hash(1));
        let task = block_on(rig.downloads.search(show_id()))
            .expect("search")
            .expect("started");
        let mut task = Box::pin(task);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
        leave_out_before(&rig, "2024-06-15");
        rig.client.held.lock().expect("lock").clear();
        assert!(task.as_mut().poll(&mut cx).is_ready());
        rig
    }

    #[test]
    fn switching_during_a_search_skips_the_episodes_left() {
        let rig = switch_during_a_search();
        assert_eq!(queried(&rig), [(1, 1)]);
        assert_eq!(added(&rig), [hash(1)]);
        assert_eq!(last(&rig.store, 1, 2), None);
    }

    #[test]
    fn switching_back_makes_skipped_episodes_searchable() {
        let rig = switch_during_a_search();
        rig.store.wanted_from.lock().expect("lock").remove(&7);
        let task = block_on(rig.downloads.search(show_id())).expect("search");
        assert!(task.is_some(), "E2 already sent");
        block_on(task.expect("started")).expect("run");
        assert_eq!(queried(&rig), [(1, 1), (1, 2)]);
    }

    #[test]
    fn unreadable_choice_is_an_error_not_everything() {
        let store = FakeStore {
            fail_wanted: true,
            ..FakeStore::default()
        };
        let rig = rig_with(store, FakeIndexer::default(), two_wanted());
        let search = block_on(rig.downloads.search(show_id())).map(|task| task.is_some());
        assert!(matches!(search, Err(Error::Store)), "search: {search:?}");
        let rows = block_on(rig.downloads.episodes(show_id())).map(|rows| rows.len());
        assert!(matches!(rows, Err(Error::Store)), "episodes: {rows:?}");
    }

    #[test]
    fn numbers_run_on_only_when_each_season_continues_the_one_before() {
        let cases: [(&[(u16, u16)], bool); 13] = [
            (&[(1, 1), (1, 2), (2, 3), (2, 4)], true),
            (&[], false),
            (&[(1, 1), (1, 2)], false),
            (&[(1, 1), (1, 2), (2, 1)], false),
            (&[(1, 1), (1, 2), (2, 4)], false),
            (&[(1, 1), (1, 2), (2, 2)], false),
            (&[(1, 1), (2, 2), (3, 1)], false),
            (&[(0, 1), (0, 2), (1, 1), (1, 2), (2, 3)], true),
            (&[(0, 1), (1, 2)], false),
            (&[(1, 1), (1, 3), (2, 4)], true),
            (&[(2, 4), (2, 3), (1, 2), (1, 1)], true),
            (&[(1, 1), (3, 2)], true),
            (&[(1, 65535), (2, 0)], false),
        ];
        for (episodes, expected) in cases {
            let keys = episodes.iter().map(|&(season, number)| key(season, number));
            assert_eq!(numbers_run_on(keys), expected, "{episodes:?}");
        }
    }

    /// An aired Episode of `season`.
    fn episode_in(season: u16, number: u16, in_library: bool) -> (Episode, bool) {
        let (mut episode, _) = episode(number, Some("2024-06-01"));
        episode.season = SeasonNumber::new(season);
        (episode, in_library)
    }

    fn offer_in(rig: &Rig, season: u16, number: u16, releases: Vec<Release>) {
        let mut results = rig.indexer.results.lock().expect("lock");
        results.insert((season, number), releases);
    }

    fn by_number(rig: &Rig) -> Vec<bool> {
        rig.indexer.by_number.lock().expect("lock").clone()
    }

    #[test]
    fn show_whose_numbers_run_on_is_searched_by_number_however_the_search_starts() {
        for scheduled in [false, true] {
            let episodes = vec![
                episode_in(0, 1, false),
                episode_in(1, 1, true),
                episode_in(1, 2, true),
                episode_in(2, 3, false),
            ];
            let rig = rig_with(FakeStore::default(), FakeIndexer::default(), episodes);
            offer_in(
                &rig,
                0,
                1,
                vec![
                    release("Breaking Bad 01 1080p", "5", 99),
                    release("Breaking.Bad.S00E01.1080p", "1", 1),
                ],
            );
            offer_in(
                &rig,
                2,
                3,
                vec![
                    release("Breaking Bad 03 2160p", "9", 99),
                    release("Breaking Bad 03-04 1080p", "8", 50),
                    release("[Group] Breaking Bad 03 1080p", "3", 1),
                ],
            );
            if scheduled {
                search_wanted(&rig).expect("pass");
            } else {
                run(&rig.downloads);
            }
            assert_eq!(queried(&rig), [(0, 1), (2, 3)], "scheduled: {scheduled}");
            assert_eq!(by_number(&rig), [false, true], "scheduled: {scheduled}");
            assert_eq!(added(&rig), [hash(1), hash(3)], "scheduled: {scheduled}");
        }
    }

    #[test]
    fn restarting_or_single_season_show_keeps_its_search_and_rules() {
        let restarting = vec![
            episode_in(1, 1, true),
            episode_in(1, 2, true),
            episode_in(2, 1, false),
        ];
        let single = vec![episode_in(1, 1, true), episode_in(1, 2, false)];
        for (episodes, season, number) in [(restarting, 2, 1), (single, 1, 2)] {
            let rig = rig_with(FakeStore::default(), FakeIndexer::default(), episodes);
            let tag = format!("S{season:02}E{number:02}");
            offer_in(
                &rig,
                season,
                number,
                vec![
                    release(&format!("Breaking Bad {number:02} 1080p"), "5", 99),
                    release(&format!("[Group] Breaking Bad {tag} 1080p"), "6", 98),
                    release(&format!("Breaking.Bad.{tag}.1080p"), "1", 1),
                ],
            );
            run(&rig.downloads);
            assert_eq!(by_number(&rig), [false], "{tag}");
            assert_eq!(added(&rig), [hash(1)], "{tag}");
        }
    }
}
