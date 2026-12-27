//! Watched marks: which Episodes and Movies a User has seen, and the one to watch next.

use std::sync::Arc;

use crate::downloads::{Download, Downloads};
use crate::releases::{Indexer, TorrentClient};
use crate::shows::{
    AirDate, Episode, EpisodeNumber, EpisodeStatus, SeasonNumber, ShowStore, TmdbId, WantedEpisodes,
};
use crate::{Error, Principal, UserId};

type Key = (SeasonNumber, EpisodeNumber);

/// Persistence port for Watched marks; each mark belongs to one User.
pub trait WatchedStore: Send + Sync + 'static {
    /// The User's marks on the Show, in no set order. Marks on Episodes no longer stored may appear.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be read.
    fn watched(
        &self,
        user: UserId,
        show: TmdbId,
    ) -> impl Future<Output = Result<Vec<Key>, Error>> + Send;
    /// Marks each Episode for the User; an existing mark stays as it was.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be written.
    fn mark_watched(
        &self,
        user: UserId,
        show: TmdbId,
        episodes: &[Key],
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Removes the User's marks on these Episodes only; missing marks are ignored.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be written.
    fn unmark_watched(
        &self,
        user: UserId,
        show: TmdbId,
        episodes: &[Key],
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// The User's Movie marks, in no set order. Marks on Movies no longer stored may appear.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be read or holds an unreadable row.
    fn watched_movies(
        &self,
        user: UserId,
    ) -> impl Future<Output = Result<Vec<TmdbId>, Error>> + Send;
    /// Marks the Movie for the User; an existing mark stays as it was.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be written.
    fn mark_movie_watched(
        &self,
        user: UserId,
        movie: TmdbId,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Removes the User's mark on this Movie only; a missing mark is ignored.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be written.
    fn unmark_movie_watched(
        &self,
        user: UserId,
        movie: TmdbId,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// An Episode as one signed-in person sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeView {
    pub episode: Episode,
    pub status: EpisodeStatus,
    pub download: Option<Download>,
    pub watched: bool,
    /// True on at most one Episode: the User's next unwatched one.
    pub next: bool,
}

/// Marks Episodes as Watched and points each User at the next one to watch.
#[derive(Debug)]
pub struct Watching<S, W, I, C> {
    store: S,
    marks: W,
    downloads: Arc<Downloads<S, I, C>>,
    now: fn() -> i64,
}

pub(crate) fn user_of(by: &Principal) -> Result<UserId, Error> {
    match by {
        Principal::User(user) => Ok(user.id),
        Principal::Admin(_) => Err(Error::NotAUser),
    }
}

/// Specials (season 0) and Episodes not out yet cannot be marked.
fn markable(season: SeasonNumber, status: EpisodeStatus) -> bool {
    season.get() >= 1 && status != EpisodeStatus::NotAired
}

impl<S: ShowStore, W: WatchedStore, I: Indexer, C: TorrentClient> Watching<S, W, I, C> {
    /// `now` supplies the unix time in seconds.
    #[must_use]
    pub fn new(store: S, marks: W, downloads: Arc<Downloads<S, I, C>>, now: fn() -> i64) -> Self {
        Self {
            store,
            marks,
            downloads,
            now,
        }
    }

    /// The Show's Episodes as `by` sees them. The Admin has no marks, so no row is watched or next.
    ///
    /// # Errors
    /// Whatever [`Downloads::episodes`] returns, or a store error.
    pub async fn episodes(&self, by: &Principal, id: TmdbId) -> Result<Vec<EpisodeView>, Error> {
        let user = user_of(by).ok();
        let rows = self.downloads.episodes(id).await?;
        let marked = match user {
            Some(user) => self.marks.watched(user, id).await?,
            None => Vec::new(),
        };
        // The furthest mark is the last marked row in store order, whatever order the marks come in.
        let start = rows
            .iter()
            .rposition(|(e, ..)| e.season.get() >= 1 && marked.contains(&(e.season, e.number)))
            .map_or(0, |furthest| furthest + 1);
        let next = user.and_then(|_| {
            rows.iter()
                .skip(start)
                .position(|(e, status, _)| markable(e.season, *status))
                .map(|offset| start + offset)
        });
        Ok(rows
            .into_iter()
            .enumerate()
            .map(|(i, (episode, status, download))| EpisodeView {
                watched: marked.contains(&(episode.season, episode.number)),
                next: next == Some(i),
                episode,
                status,
                download,
            })
            .collect())
    }

    /// Marks one Episode as Watched. A Show unsubscribed mid-call keeps the mark, as marks outlive
    /// the Subscription.
    ///
    /// # Errors
    /// `NotAUser` for the Admin, `UnknownShow`, `UnknownEpisode`, `NotMarkable`, `Clock`, or a
    /// store error.
    pub async fn mark(
        &self,
        by: &Principal,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
    ) -> Result<(), Error> {
        let user = user_of(by)?;
        let now = (self.now)();
        let episodes = self
            .store
            .show_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        let today = AirDate::from_unix_secs(now).ok_or(Error::Clock)?;
        let (episode, in_library) = episodes
            .iter()
            .find(|(e, _)| (e.season, e.number) == (season, number))
            .ok_or(Error::UnknownEpisode)?;
        // Wanted and Left out are equally markable, so the Show's choice is not read.
        let wanted = WantedEpisodes::Everything;
        if !markable(
            season,
            EpisodeStatus::of(*in_library, episode.air_date, today, wanted),
        ) {
            return Err(Error::NotMarkable);
        }
        self.marks.mark_watched(user, id, &[(season, number)]).await
    }

    /// Removes the User's mark on one Episode. An unmarked or unknown Episode is `Ok`.
    ///
    /// # Errors
    /// `NotAUser` for the Admin, `UnknownShow`, or a store error.
    pub async fn unmark(
        &self,
        by: &Principal,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
    ) -> Result<(), Error> {
        let user = user_of(by)?;
        self.store
            .show_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        self.marks
            .unmark_watched(user, id, &[(season, number)])
            .await
    }

    /// Marks every markable Episode of the season as Watched; a season with none is `Ok`.
    ///
    /// # Errors
    /// `NotAUser` for the Admin, `UnknownShow`, `Clock`, or a store error.
    pub async fn mark_season(
        &self,
        by: &Principal,
        id: TmdbId,
        season: SeasonNumber,
    ) -> Result<(), Error> {
        let user = user_of(by)?;
        let now = (self.now)();
        let episodes = self
            .store
            .show_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        let today = AirDate::from_unix_secs(now).ok_or(Error::Clock)?;
        // Wanted and Left out are equally markable, so the Show's choice is not read.
        let wanted = WantedEpisodes::Everything;
        let keys: Vec<Key> = episodes
            .iter()
            .filter(|(e, in_library)| {
                e.season == season
                    && markable(
                        e.season,
                        EpisodeStatus::of(*in_library, e.air_date, today, wanted),
                    )
            })
            .map(|(e, _)| (e.season, e.number))
            .collect();
        if keys.is_empty() {
            return Ok(());
        }
        self.marks.mark_watched(user, id, &keys).await
    }

    /// Removes the User's marks on every stored Episode of the season.
    ///
    /// # Errors
    /// `NotAUser` for the Admin, `UnknownShow`, or a store error.
    pub async fn unmark_season(
        &self,
        by: &Principal,
        id: TmdbId,
        season: SeasonNumber,
    ) -> Result<(), Error> {
        let user = user_of(by)?;
        let episodes = self
            .store
            .show_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        let keys: Vec<Key> = episodes
            .iter()
            .filter(|(e, _)| e.season == season)
            .map(|(e, _)| (e.season, e.number))
            .collect();
        self.marks.unmark_watched(user, id, &keys).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::*;
    use crate::block_on;
    use crate::fakes::{FakeClient, FakeIndexer, FakeStore, FakeWatched, admin, alice, bob, hash};
    use crate::{LastSearch, ReleaseRules, SearchOutcome, Show, ShowSummary};

    const NOW: i64 = 1_718_452_800;

    fn now() -> i64 {
        NOW
    }

    fn id(n: u32) -> TmdbId {
        TmdbId::new(n).expect("id")
    }

    fn k(season: u16, number: u16) -> Key {
        (SeasonNumber::new(season), EpisodeNumber::new(number))
    }

    fn ep(season: u16, number: u16, air_date: Option<&str>) -> Episode {
        Episode {
            season: SeasonNumber::new(season),
            number: EpisodeNumber::new(number),
            title: format!("S{season}E{number}"),
            air_date: air_date.map(|d| AirDate::parse(d).expect("date")),
        }
    }

    /// Shows 7 and 8 on 2024-06-15: S0E1 is a special, S1E5 and S2E3 have not aired, and S2E1 is in
    /// the Library on show 7, and S1E2 on show 7 was searched for in vain.
    fn seeded() -> FakeStore {
        let store = FakeStore::default();
        let episodes = vec![
            ep(0, 1, Some("2023-01-01")),
            ep(1, 1, Some("2024-01-01")),
            ep(1, 2, Some("2024-01-08")),
            ep(1, 3, Some("2024-01-15")),
            ep(1, 4, Some("2024-06-15")),
            ep(1, 5, Some("2024-06-16")),
            ep(2, 1, None),
            ep(2, 2, Some("2024-02-01")),
            ep(2, 3, None),
        ];
        for show in [7, 8] {
            let summary = ShowSummary {
                id: id(show),
                title: "Show".to_owned(),
                first_air_date: None,
                poster_url: None,
                origin_country: None,
            };
            let show = Show {
                summary,
                episodes: episodes.clone(),
            };
            assert!(block_on(store.insert_show(&show)).expect("insert"));
        }
        let (season, number) = k(2, 1);
        assert!(block_on(store.claim_download(id(7), season, number, &hash(1), 0)).expect("claim"));
        assert!(block_on(store.mark_imported(id(7), season, number, &hash(1))).expect("import"));
        let (season, number) = k(1, 2);
        let search = LastSearch {
            at: 0,
            outcome: SearchOutcome::NotFound,
            import_error: None,
        };
        block_on(store.record_search(id(7), season, number, &search)).expect("search");
        store
    }

    struct Rig {
        watching: Watching<FakeStore, FakeWatched, FakeIndexer, FakeClient>,
        marks: FakeWatched,
        downloads: Arc<Downloads<FakeStore, FakeIndexer, FakeClient>>,
    }

    fn rig_with(store: FakeStore, marks: FakeWatched, now: fn() -> i64) -> Rig {
        let downloads = Arc::new(Downloads::new(
            store.clone(),
            FakeIndexer::default(),
            FakeClient::default(),
            ReleaseRules::default(),
            now,
        ));
        Rig {
            watching: Watching::new(store, marks.clone(), Arc::clone(&downloads), now),
            marks,
            downloads,
        }
    }

    fn rig() -> Rig {
        rig_with(seeded(), FakeWatched::default(), now)
    }

    fn views(rig: &Rig, by: &Principal) -> Vec<EpisodeView> {
        block_on(rig.watching.episodes(by, id(7))).expect("episodes")
    }

    fn mark(rig: &Rig, by: &Principal, show: u32, key: Key) -> Result<(), Error> {
        block_on(rig.watching.mark(by, id(show), key.0, key.1))
    }

    fn unmark(rig: &Rig, by: &Principal, show: u32, key: Key) -> Result<(), Error> {
        block_on(rig.watching.unmark(by, id(show), key.0, key.1))
    }

    fn mark_season(rig: &Rig, by: &Principal, show: u32, season: u16) -> Result<(), Error> {
        block_on(
            rig.watching
                .mark_season(by, id(show), SeasonNumber::new(season)),
        )
    }

    fn unmark_season(rig: &Rig, by: &Principal, show: u32, season: u16) -> Result<(), Error> {
        block_on(
            rig.watching
                .unmark_season(by, id(show), SeasonNumber::new(season)),
        )
    }

    fn nexts(views: &[EpisodeView]) -> Vec<(u16, u16)> {
        keys(views, |v| v.next)
    }

    fn watched(views: &[EpisodeView]) -> Vec<(u16, u16)> {
        keys(views, |v| v.watched)
    }

    fn keys(views: &[EpisodeView], pick: fn(&EpisodeView) -> bool) -> Vec<(u16, u16)> {
        views
            .iter()
            .filter(|v| pick(v))
            .map(|v| (v.episode.season.get(), v.episode.number.get()))
            .collect()
    }

    #[test]
    fn nothing_watched_points_next_at_the_first_markable_episode() {
        let rig = rig();
        let rows = views(&rig, &alice());
        assert_eq!(nexts(&rows), [(1, 1)]);
        assert_eq!(watched(&rows), []);
    }

    #[test]
    fn next_follows_the_furthest_mark_not_the_first_gap() {
        let rig = rig();
        mark(&rig, &alice(), 7, k(1, 1)).expect("mark");
        mark(&rig, &alice(), 7, k(1, 3)).expect("mark");
        assert_eq!(nexts(&views(&rig, &alice())), [(1, 4)]);
    }

    #[test]
    fn next_skips_not_aired_and_counts_a_library_episode() {
        let rig = rig();
        mark(&rig, &alice(), 7, k(1, 4)).expect("mark");
        assert_eq!(nexts(&views(&rig, &alice())), [(2, 1)]);
        mark(&rig, &alice(), 7, k(2, 1)).expect("a Library Episode without an air date");
        let rows = views(&rig, &alice());
        assert_eq!(watched(&rows), [(1, 4), (2, 1)]);
        assert_eq!(nexts(&rows), [(2, 2)]);
    }

    #[test]
    fn marking_the_last_markable_episode_leaves_no_next() {
        let rig = rig();
        mark(&rig, &alice(), 7, k(2, 2)).expect("mark");
        mark(&rig, &alice(), 7, k(1, 3)).expect("mark");
        let rows = views(&rig, &alice());
        assert_eq!(nexts(&rows), []);
        assert_eq!(watched(&rows), [(1, 3), (2, 2)]);
    }

    #[test]
    fn one_users_marks_are_invisible_to_another() {
        let rig = rig();
        mark(&rig, &alice(), 7, k(1, 2)).expect("mark");
        let rows = views(&rig, &bob());
        assert_eq!(watched(&rows), []);
        assert_eq!(nexts(&rows), [(1, 1)]);
        assert_eq!(watched(&views(&rig, &alice())), [(1, 2)]);
    }

    #[test]
    fn marking_records_one_episode_and_unmarking_undoes_it() {
        let rig = rig();
        mark(&rig, &alice(), 7, k(1, 1)).expect("mark");
        mark(&rig, &alice(), 7, k(1, 2)).expect("mark");
        mark(&rig, &alice(), 7, k(1, 2)).expect("mark again");
        assert_eq!(watched(&views(&rig, &alice())), [(1, 1), (1, 2)]);
        unmark(&rig, &alice(), 7, k(1, 2)).expect("unmark");
        assert_eq!(watched(&views(&rig, &alice())), [(1, 1)]);
        unmark(&rig, &bob(), 7, k(1, 1)).expect("bob unmarks his own");
        unmark(&rig, &alice(), 7, k(1, 2)).expect("unmark again");
        unmark(&rig, &alice(), 7, k(9, 9)).expect("unmark unknown");
        assert_eq!(watched(&views(&rig, &alice())), [(1, 1)]);
    }

    #[test]
    fn not_aired_or_unknown_episodes_cannot_be_marked() {
        let rig = rig();
        for key in [k(1, 5), k(2, 3), k(0, 1)] {
            assert!(matches!(
                mark(&rig, &alice(), 7, key),
                Err(Error::NotMarkable)
            ));
        }
        assert!(matches!(
            mark(&rig, &alice(), 7, k(9, 9)),
            Err(Error::UnknownEpisode)
        ));
        assert!(matches!(
            mark(&rig, &alice(), 99, k(1, 1)),
            Err(Error::UnknownShow)
        ));
        assert!(matches!(
            unmark(&rig, &alice(), 99, k(1, 1)),
            Err(Error::UnknownShow)
        ));
        assert!(rig.marks.marks.lock().expect("lock").is_empty());
    }

    #[test]
    fn the_admin_has_no_marks_and_cannot_mark() {
        let rig = rig();
        let rows = views(&rig, &admin());
        assert!(rows.iter().all(|v| !v.watched && !v.next));
        assert_eq!(rig.marks.reads.load(Ordering::SeqCst), 0);

        let down = FakeStore {
            fail: true,
            ..FakeStore::default()
        };
        let rig = rig_with(down, FakeWatched::default(), now);
        assert!(matches!(
            mark(&rig, &admin(), 7, k(1, 1)),
            Err(Error::NotAUser)
        ));
        assert!(matches!(
            unmark(&rig, &admin(), 7, k(1, 1)),
            Err(Error::NotAUser)
        ));
        assert!(matches!(
            mark_season(&rig, &admin(), 7, 1),
            Err(Error::NotAUser)
        ));
        assert!(matches!(
            unmark_season(&rig, &admin(), 7, 1),
            Err(Error::NotAUser)
        ));
        assert!(rig.marks.marks.lock().expect("lock").is_empty());
    }

    #[test]
    fn the_clock_is_read_before_the_show() {
        static CLOCK: AtomicI64 = AtomicI64::new(NOW);
        let store = FakeStore {
            on_read: Some(|| CLOCK.store(i64::MAX, Ordering::SeqCst)),
            ..seeded()
        };
        let rig = rig_with(store, FakeWatched::default(), || {
            CLOCK.load(Ordering::SeqCst)
        });
        mark(&rig, &alice(), 7, k(1, 4)).expect("mark");
        let (season, number) = k(1, 4);
        let stored = rig.marks.marks.lock().expect("lock").clone();
        assert_eq!(stored, [(1, 7, season, number)].into());

        CLOCK.store(NOW, Ordering::SeqCst);
        mark_season(&rig, &alice(), 7, 1).expect("mark season");
        let stored = rig.marks.marks.lock().expect("lock").clone();
        let season_one = (1..=4).map(|n| (1, 7, SeasonNumber::new(1), EpisodeNumber::new(n)));
        assert_eq!(stored, season_one.chain([(1, 7, season, number)]).collect());
    }

    #[test]
    fn store_and_clock_failures_reach_the_caller() {
        let failing = FakeWatched {
            fail: true,
            ..FakeWatched::default()
        };
        let rig = rig_with(seeded(), failing, now);
        assert!(matches!(
            block_on(rig.watching.episodes(&alice(), id(7))),
            Err(Error::Store)
        ));
        assert!(matches!(
            mark(&rig, &alice(), 7, k(1, 1)),
            Err(Error::Store)
        ));
        assert!(matches!(
            unmark(&rig, &alice(), 7, k(1, 1)),
            Err(Error::Store)
        ));

        let rig = rig_with(seeded(), FakeWatched::default(), || i64::MAX);
        assert!(matches!(
            mark(&rig, &alice(), 7, k(1, 1)),
            Err(Error::Clock)
        ));
        assert!(matches!(
            mark(&rig, &alice(), 99, k(1, 1)),
            Err(Error::UnknownShow)
        ));
        assert!(matches!(
            mark_season(&rig, &alice(), 7, 1),
            Err(Error::Clock)
        ));
        assert!(matches!(
            mark_season(&rig, &alice(), 99, 1),
            Err(Error::UnknownShow)
        ));
    }

    #[test]
    fn marking_a_season_marks_every_markable_episode_in_it() {
        let rig = rig();
        mark_season(&rig, &alice(), 7, 1).expect("mark season");
        let rows = views(&rig, &alice());
        assert_eq!(watched(&rows), [(1, 1), (1, 2), (1, 3), (1, 4)]);
        let downloads = block_on(rig.downloads.episodes(id(7))).expect("rows");
        assert_eq!(rows.len(), downloads.len());
        assert!(downloads.iter().any(|(.., download)| download.is_some()));
        for (view, (episode, status, download)) in rows.into_iter().zip(downloads) {
            assert_eq!(
                (view.episode, view.status, view.download),
                (episode, status, download)
            );
        }
    }

    #[test]
    fn marking_a_season_marks_its_library_episode_but_not_one_unaired() {
        let rig = rig();
        mark_season(&rig, &alice(), 7, 2).expect("mark season");
        assert_eq!(watched(&views(&rig, &alice())), [(2, 1), (2, 2)]);
    }

    #[test]
    fn marking_a_season_again_keeps_existing_marks() {
        let rig = rig();
        mark(&rig, &alice(), 7, k(1, 2)).expect("mark");
        mark_season(&rig, &alice(), 7, 1).expect("mark season");
        mark_season(&rig, &alice(), 7, 1).expect("mark season again");
        assert_eq!(
            watched(&views(&rig, &alice())),
            [(1, 1), (1, 2), (1, 3), (1, 4)]
        );
    }

    #[test]
    fn unmarking_a_season_removes_only_this_users_marks_in_it() {
        let rig = rig();
        mark(&rig, &alice(), 7, k(1, 1)).expect("mark");
        mark(&rig, &alice(), 7, k(1, 3)).expect("mark");
        mark(&rig, &alice(), 7, k(2, 2)).expect("mark");
        mark(&rig, &alice(), 8, k(1, 1)).expect("mark");
        mark(&rig, &bob(), 7, k(1, 1)).expect("mark");
        unmark_season(&rig, &alice(), 7, 1).expect("unmark season");
        assert_eq!(watched(&views(&rig, &alice())), [(2, 2)]);
        let other = block_on(rig.watching.episodes(&alice(), id(8))).expect("episodes");
        assert_eq!(watched(&other), [(1, 1)]);
        assert_eq!(watched(&views(&rig, &bob())), [(1, 1)]);
    }

    #[test]
    fn a_season_with_no_markable_episode_marks_nothing() {
        let failing = FakeWatched {
            fail: true,
            ..FakeWatched::default()
        };
        let rig = rig_with(seeded(), failing, now);
        mark_season(&rig, &alice(), 7, 3).expect("no such season");
        mark_season(&rig, &alice(), 7, 0).expect("specials");
        assert!(matches!(
            mark_season(&rig, &alice(), 99, 1),
            Err(Error::UnknownShow)
        ));
        assert!(matches!(
            unmark_season(&rig, &alice(), 99, 1),
            Err(Error::UnknownShow)
        ));
    }

    #[test]
    fn left_out_episodes_can_be_marked_and_are_next() {
        let store = seeded();
        let from = AirDate::parse("2024-01-02").expect("date");
        store.wanted_from.lock().expect("lock").insert(7, from);
        let rig = rig_with(store, FakeWatched::default(), now);
        assert_eq!(nexts(&views(&rig, &alice())), [(1, 1)]);
        mark(&rig, &alice(), 7, k(1, 1)).expect("mark");
        mark_season(&rig, &bob(), 7, 1).expect("season");
        assert_eq!(watched(&views(&rig, &bob()))[0], (1, 1));
    }
}
