//! Searching for Wanted Episodes and sending the chosen Release to the torrent client.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use crate::Error;
use crate::releases::{AddError, EpisodeQuery, Indexer, ReleaseRules, ShowName, TorrentClient};
use crate::shows::{
    AirDate, EpisodeNumber, EpisodeStatus, LastSearch, SearchOutcome, SeasonNumber, ShowStore,
    ShowSummary, TmdbId,
};

type Key = (SeasonNumber, EpisodeNumber);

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
    /// that searches them. The caller runs it. `None` if a search of this Show is already
    /// running or no Episode is searchable.
    ///
    /// # Errors
    /// `UnknownShow` if not subscribed, `Clock` if the clock is out of range, or a store error.
    pub async fn search(
        self: &Arc<Self>,
        id: TmdbId,
    ) -> Result<Option<impl Future<Output = ()> + Send + 'static + use<S, I, C>>, Error> {
        let episodes = self
            .store
            .show_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        let today = AirDate::from_unix_secs((self.now)()).ok_or(Error::Clock)?;
        let searches = self.store.searches(id).await?;
        let todo: Vec<Key> = episodes
            .into_iter()
            .filter(|(e, in_library)| {
                EpisodeStatus::of(*in_library, e.air_date, today) == EpisodeStatus::Wanted
                    && !searches.iter().any(|(season, number, last)| {
                        (*season, *number) == (e.season, e.number)
                            && matches!(last.outcome, SearchOutcome::Sent(_))
                    })
            })
            .map(|(e, _)| (e.season, e.number))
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
            searching.insert(id, todo.iter().copied().collect());
        }
        let running = Running {
            downloads: Arc::clone(self),
            id,
        };
        Ok(Some(async move {
            running.downloads.run(&summary, &todo).await;
        }))
    }

    /// Stops at a store error. After an indexer or client failure, the remaining Episodes
    /// are stored as `Failed` with no further port calls.
    async fn run(&self, summary: &ShowSummary, todo: &[Key]) {
        let name = ShowName::new(summary);
        let mut healthy = true;
        for &(season, number) in todo {
            let result = if healthy {
                self.send(summary, &name, season, number).await
            } else {
                self.fail(summary.id, season, number).await.map(|()| false)
            };
            match result {
                Ok(still_healthy) => healthy = still_healthy,
                Err(_) => return,
            }
            self.searching
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(summary.id)
                .and_modify(|left| {
                    left.remove(&(season, number));
                });
        }
    }

    /// Returns whether the ports are still usable for the next Episode.
    async fn send(
        &self,
        summary: &ShowSummary,
        name: &ShowName,
        season: SeasonNumber,
        number: EpisodeNumber,
    ) -> Result<bool, Error> {
        let id = summary.id;
        let query = EpisodeQuery {
            show: id,
            title: &summary.title,
            season,
            number,
        };
        let Ok(releases) = self.indexer.search(&query).await else {
            return self.fail(id, season, number).await.map(|()| false);
        };
        let Some(release) = self.rules.choose(name, season, number, &releases) else {
            let search = LastSearch {
                at: (self.now)(),
                outcome: SearchOutcome::NotFound,
            };
            return self
                .store
                .record_search(id, season, number, &search)
                .await
                .map(|()| true);
        };
        let Ok(torrent) = self.indexer.torrent(&release.link).await else {
            return self.fail(id, season, number).await.map(|()| false);
        };
        let claimed = self
            .store
            .claim_download(id, season, number, &torrent.hash, (self.now)())
            .await?;
        if !claimed {
            return Ok(true);
        }
        match self.client.add(&torrent).await {
            Ok(()) => Ok(true),
            Err(AddError::Rejected) => self
                .store
                .release_download(id, season, number, &torrent.hash, (self.now)())
                .await
                .map(|()| false),
            // The torrent may be in the client, so the claim stays.
            Err(AddError::Unknown) => Ok(false),
        }
    }

    async fn fail(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
    ) -> Result<(), Error> {
        let search = LastSearch {
            at: (self.now)(),
            outcome: SearchOutcome::Failed,
        };
        self.store.record_search(id, season, number, &search).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_on;
    use crate::fakes::{FakeClient, FakeIndexer, FakeStore, hash};
    use crate::{CountryCode, DownloadLink, Episode, Release};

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
        ShowSummary {
            id: show_id(),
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
        block_on(task);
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
        LastSearch { at: NOW, outcome }
    }

    fn added(rig: &Rig) -> Vec<crate::InfoHash> {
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
        block_on(task_a);
        block_on(task_b);
        assert_eq!(added(&a), [hash(1), hash(2)]);
    }

    #[test]
    fn second_search_while_one_runs_starts_nothing() {
        let rig = rig();
        let first = block_on(rig.downloads.search(show_id())).expect("search");
        assert!(first.is_some());
        let second = block_on(rig.downloads.search(show_id())).expect("search");
        assert!(second.is_none());
        block_on(first.expect("started"));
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
}
