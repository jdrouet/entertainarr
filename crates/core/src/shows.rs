//! Shows, their Episodes and the dates that decide what is wanted.

use std::fmt;
use std::num::NonZeroU32;

use crate::{Error, InfoHash};

/// A Show's TMDB identity; always positive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TmdbId(NonZeroU32);

impl TmdbId {
    /// Returns `None` for 0.
    #[must_use]
    pub fn new(id: u32) -> Option<Self> {
        NonZeroU32::new(id).map(Self)
    }

    #[must_use]
    pub fn get(self) -> u32 {
        self.0.get()
    }
}

/// A season's number; 0 is TMDB's "Specials".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SeasonNumber(u16);

impl SeasonNumber {
    #[must_use]
    pub fn new(number: u16) -> Self {
        Self(number)
    }

    #[must_use]
    pub fn get(self) -> u16 {
        self.0
    }
}

/// An Episode's number within its season.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct EpisodeNumber(u16);

impl EpisodeNumber {
    #[must_use]
    pub fn new(number: u16) -> Self {
        Self(number)
    }

    #[must_use]
    pub fn get(self) -> u16 {
        self.0
    }
}

/// A Gregorian calendar date in years 0..=9999. Field order makes the derived `Ord` chronological.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct AirDate {
    year: u16,
    month: u8,
    day: u8,
}

const MIN_UNIX_SECS: i64 = -62_167_219_200;
const MAX_UNIX_SECS: i64 = 253_402_300_799;

impl AirDate {
    /// Accepts exactly `YYYY-MM-DD` in ASCII digits and a date that exists.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        let year = u16::try_from(digits(&bytes[..4])?).ok()?;
        let month = u8::try_from(digits(&bytes[5..7])?).ok()?;
        let day = u8::try_from(digits(&bytes[8..])?).ok()?;
        if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
            return None;
        }
        Some(Self { year, month, day })
    }

    #[must_use]
    pub fn year(self) -> u16 {
        self.year
    }

    /// The UTC date of a unix time; `None` outside years 0..=9999.
    // ponytail: UTC can differ by a day from the household's local date; add a timezone setting if reported.
    #[must_use]
    pub fn from_unix_secs(secs: i64) -> Option<Self> {
        if !(MIN_UNIX_SECS..=MAX_UNIX_SECS).contains(&secs) {
            return None;
        }
        // Civil-from-days, with eras of 400 years starting on 0000-03-01.
        let z = secs.div_euclid(86_400) + 719_468;
        let era = z.div_euclid(146_097);
        let day_of_era = z.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted_month = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
        let month = if shifted_month < 10 {
            shifted_month + 3
        } else {
            shifted_month - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        Some(Self {
            year: u16::try_from(year).ok()?,
            month: u8::try_from(month).ok()?,
            day: u8::try_from(day).ok()?,
        })
    }
}

impl fmt::Display for AirDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn digits(bytes: &[u8]) -> Option<u32> {
    bytes.iter().try_fold(0u32, |acc, &b| {
        b.is_ascii_digit().then(|| acc * 10 + u32::from(b - b'0'))
    })
}

fn days_in_month(year: u16, month: u8) -> u8 {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A two-letter country code, stored lowercase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountryCode(String);

impl CountryCode {
    /// Returns `None` unless `s` is exactly 2 ASCII letters.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        (s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic()))
            .then(|| Self(s.to_ascii_lowercase()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a search lists and a Subscription shows for a Show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowSummary {
    pub id: TmdbId,
    pub title: String,
    pub first_air_date: Option<AirDate>,
    pub poster_url: Option<String>,
    pub origin_country: Option<CountryCode>,
}

/// One Episode of a Show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    pub season: SeasonNumber,
    pub number: EpisodeNumber,
    pub title: String,
    pub air_date: Option<AirDate>,
}

/// A Show with all its Episodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Show {
    pub summary: ShowSummary,
    pub episodes: Vec<Episode>,
}

/// Where an Episode stands: in the Library, to look for, or not out yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpisodeStatus {
    Library,
    Wanted,
    NotAired,
}

impl EpisodeStatus {
    /// An Episode aired on `today` already counts as aired; one with no air date has not.
    #[must_use]
    pub fn of(in_library: bool, air_date: Option<AirDate>, today: AirDate) -> Self {
        if in_library {
            Self::Library
        } else if air_date.is_some_and(|date| date <= today) {
            Self::Wanted
        } else {
            Self::NotAired
        }
    }
}

/// Port to the source of Show data.
pub trait Metadata: Send + Sync + 'static {
    /// The query arrives trimmed and non-empty. No match is `Ok` with an empty list.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn search_shows(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Vec<ShowSummary>, Error>> + Send;
    /// Returns `None` when the source has no Show with this id.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn show(&self, id: TmdbId) -> impl Future<Output = Result<Option<Show>, Error>> + Send;
}

/// What the last search for an Episode ended in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchOutcome {
    NotFound,
    Failed,
    /// A Release was chosen and its torrent claimed under this hash.
    Sent(InfoHash),
}

/// The last search for an Episode: unix seconds and its outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastSearch {
    pub at: i64,
    pub outcome: SearchOutcome,
}

/// Persistence port for Subscriptions: a stored Show is a Subscription.
pub trait ShowStore: Send + Sync + 'static {
    /// Stores the Show and its Episodes as one Subscription; `false`, with nothing changed,
    /// if its TMDB id is already stored. Atomic: of concurrent calls for one id, one returns `true`.
    /// On error, nothing is stored. Episodes repeating a (season, number) keep the first.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn insert_show(&self, show: &Show) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Lists Shows ordered by title, then id.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn list_shows(&self) -> impl Future<Output = Result<Vec<ShowSummary>, Error>> + Send;
    /// Ordered by season, then number; the store owns the order. The bool is "in the Library".
    /// `None` if the Show is not stored; `Some` of an empty list for a stored Show with no Episodes.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn show_episodes(
        &self,
        id: TmdbId,
    ) -> impl Future<Output = Result<Option<Vec<(Episode, bool)>>, Error>> + Send;
    /// Removes the Show and its Episodes only; `false` for an unknown id.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn delete_show(&self, id: TmdbId) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Each Episode's last search, in no set order; never-searched Episodes are absent.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn searches(
        &self,
        id: TmdbId,
    ) -> impl Future<Output = Result<Vec<(SeasonNumber, EpisodeNumber, LastSearch)>, Error>> + Send;
    /// Records a `NotFound` or `Failed` search. A claimed Episode and an unknown one are left
    /// as they were, with `Ok`.
    ///
    /// # Errors
    /// `Store` for a `Sent` outcome, because only a claim sets a hash, or if the store fails.
    fn record_search(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        search: &LastSearch,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Atomically claims the Episode under `hash`; `true` only for the one caller that finds it
    /// unclaimed. Of concurrent claims, exactly one wins. `false` for a claimed or unknown Episode.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn claim_download(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Gives up a claim after a failed add: if the Episode is claimed under `hash`, clears it and
    /// records a `Failed` search at `at`. Any other claim is left as it was.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn release_download(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// Search for Shows, subscribe to them and read their Episodes.
#[derive(Debug)]
pub struct Subscriptions<M, S> {
    metadata: M,
    store: S,
    now: fn() -> i64,
}

impl<M: Metadata, S: ShowStore> Subscriptions<M, S> {
    /// `now` supplies the unix time in seconds.
    #[must_use]
    pub fn new(metadata: M, store: S, now: fn() -> i64) -> Self {
        Self {
            metadata,
            store,
            now,
        }
    }

    /// Searches the metadata source for Shows matching the trimmed query.
    ///
    /// # Errors
    /// `EmptyQuery` for a blank query, before the source is asked, or a metadata error.
    pub async fn search(&self, query: &str) -> Result<Vec<ShowSummary>, Error> {
        let query = query.trim();
        if query.is_empty() {
            return Err(Error::EmptyQuery);
        }
        self.metadata.search_shows(query).await
    }

    /// Subscribes to a Show with its regular Episodes; Specials (season 0) are not kept.
    /// Returns `false` if already subscribed; the stored data is then left as it was.
    ///
    /// # Errors
    /// `UnknownShow`, or a metadata or store error; nothing is stored on error.
    pub async fn subscribe(&self, id: TmdbId) -> Result<bool, Error> {
        let mut show = self.metadata.show(id).await?.ok_or(Error::UnknownShow)?;
        show.episodes.retain(|e| e.season.get() != 0);
        self.store.insert_show(&show).await
    }

    /// Lists the subscribed Shows ordered by title, then id.
    ///
    /// # Errors
    /// Returns an error if the store fails.
    pub async fn list(&self) -> Result<Vec<ShowSummary>, Error> {
        self.store.list_shows().await
    }

    /// Unsubscribes from a Show, deleting it and its Episodes. No file is deleted.
    ///
    /// # Errors
    /// `UnknownShow` if not subscribed, or a store error.
    pub async fn unsubscribe(&self, id: TmdbId) -> Result<(), Error> {
        if self.store.delete_show(id).await? {
            Ok(())
        } else {
            Err(Error::UnknownShow)
        }
    }

    /// Lists a subscribed Show's Episodes, by season then number, with their status today (UTC).
    ///
    /// # Errors
    /// `UnknownShow` if not subscribed, `Clock` if the clock is out of range, or a store error.
    pub async fn episodes(&self, id: TmdbId) -> Result<Vec<(Episode, EpisodeStatus)>, Error> {
        let episodes = self
            .store
            .show_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)?;
        let today = AirDate::from_unix_secs((self.now)()).ok_or(Error::Clock)?;
        Ok(episodes
            .into_iter()
            .map(|(e, in_library)| {
                let status = EpisodeStatus::of(in_library, e.air_date, today);
                (e, status)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::collections::btree_map::Entry;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::block_on;

    const NOW: i64 = 1_718_452_800;

    type Rows = Arc<Mutex<BTreeMap<u32, (ShowSummary, Vec<(Episode, bool)>)>>>;

    #[derive(Clone, Default)]
    struct FakeMetadata {
        results: Vec<ShowSummary>,
        shows: Arc<Mutex<Vec<Show>>>,
        queries: Arc<Mutex<Vec<String>>>,
        fail: bool,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl Metadata for FakeMetadata {
        async fn search_shows(&self, query: &str) -> Result<Vec<ShowSummary>, Error> {
            if self.fail {
                return Err(Error::Metadata);
            }
            self.queries.lock().expect("lock").push(query.to_owned());
            Ok(self.results.clone())
        }
        async fn show(&self, id: TmdbId) -> Result<Option<Show>, Error> {
            if self.fail {
                return Err(Error::Metadata);
            }
            let shows = self.shows.lock().expect("lock");
            Ok(shows.iter().find(|s| s.summary.id == id).cloned())
        }
    }

    #[derive(Clone, Default)]
    struct FakeStore {
        rows: Rows,
        fail: bool,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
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
            _: TmdbId,
        ) -> Result<Vec<(SeasonNumber, EpisodeNumber, LastSearch)>, Error> {
            Ok(vec![])
        }
        async fn record_search(
            &self,
            _: TmdbId,
            _: SeasonNumber,
            _: EpisodeNumber,
            _: &LastSearch,
        ) -> Result<(), Error> {
            Ok(())
        }
        async fn claim_download(
            &self,
            _: TmdbId,
            _: SeasonNumber,
            _: EpisodeNumber,
            _: &InfoHash,
            _: i64,
        ) -> Result<bool, Error> {
            Ok(true)
        }
        async fn release_download(
            &self,
            _: TmdbId,
            _: SeasonNumber,
            _: EpisodeNumber,
            _: &InfoHash,
            _: i64,
        ) -> Result<(), Error> {
            Ok(())
        }
    }

    fn now() -> i64 {
        NOW
    }

    fn far_future() -> i64 {
        i64::MAX
    }

    static TICKS: AtomicI64 = AtomicI64::new(0);

    fn ticking() -> i64 {
        1_718_495_999 + TICKS.fetch_add(1, Ordering::SeqCst)
    }

    fn id(id: u32) -> TmdbId {
        TmdbId::new(id).expect("id")
    }

    fn summary(id_: u32, title: &str, poster: Option<&str>) -> ShowSummary {
        ShowSummary {
            id: id(id_),
            title: title.to_owned(),
            first_air_date: None,
            poster_url: poster.map(str::to_owned),
            origin_country: None,
        }
    }

    #[test]
    fn country_code_is_two_ascii_letters_lowercased() {
        assert_eq!(
            CountryCode::parse("US").as_ref().map(CountryCode::as_str),
            Some("us")
        );
        for bad in ["USA", "u1", "", "é", "ée"] {
            assert_eq!(CountryCode::parse(bad), None, "{bad:?}");
        }
    }

    fn episode(season: u16, number: u16, air_date: Option<&str>) -> Episode {
        Episode {
            season: SeasonNumber::new(season),
            number: EpisodeNumber::new(number),
            title: format!("S{season}E{number}"),
            air_date: air_date.map(date),
        }
    }

    fn breaking_bad() -> Show {
        Show {
            summary: summary(1396, "Breaking Bad", Some("p1")),
            episodes: vec![
                episode(2, 1, None),
                episode(0, 1, Some("2009-02-17")),
                episode(1, 1, Some("2008-01-20")),
                episode(1, 2, Some("2008-01-27")),
            ],
        }
    }

    fn game_of_thrones() -> Show {
        Show {
            summary: summary(1399, "Game of Thrones", None),
            episodes: vec![episode(1, 1, Some("2011-04-17"))],
        }
    }

    type Subs = Subscriptions<FakeMetadata, FakeStore>;

    fn subs() -> (Subs, FakeMetadata, FakeStore) {
        let metadata = FakeMetadata {
            results: vec![
                summary(1396, "Breaking Bad", Some("p1")),
                summary(1399, "Game of Thrones", None),
            ],
            shows: Arc::new(Mutex::new(vec![breaking_bad(), game_of_thrones()])),
            ..FakeMetadata::default()
        };
        let store = FakeStore::default();
        (
            Subscriptions::new(metadata.clone(), store.clone(), now),
            metadata,
            store,
        )
    }

    fn stored(store: &FakeStore, id_: u32) -> Option<(ShowSummary, Vec<(Episode, bool)>)> {
        store.rows.lock().expect("lock").get(&id_).cloned()
    }

    fn regular_breaking_bad_episodes() -> Vec<(Episode, bool)> {
        vec![
            (episode(1, 1, Some("2008-01-20")), false),
            (episode(1, 2, Some("2008-01-27")), false),
            (episode(2, 1, None), false),
        ]
    }

    #[test]
    fn search_sends_the_trimmed_query_and_returns_matches() {
        let (subs, metadata, _) = subs();
        let found = block_on(subs.search("  breaking ")).expect("search");
        assert_eq!(found, metadata.results);
        assert_eq!(*metadata.queries.lock().expect("lock"), ["breaking"]);
    }

    #[test]
    fn blank_search_is_refused_without_asking_metadata() {
        let (subs, metadata, _) = subs();
        for query in ["", " \t "] {
            assert!(
                matches!(block_on(subs.search(query)), Err(Error::EmptyQuery)),
                "{query:?}"
            );
        }
        assert!(metadata.queries.lock().expect("lock").is_empty());
    }

    #[test]
    fn search_failure_reaches_the_caller() {
        let (mut subs, _, _) = subs();
        subs.metadata.fail = true;
        assert!(matches!(block_on(subs.search("x")), Err(Error::Metadata)));
    }

    #[test]
    fn subscribing_stores_the_show_with_every_regular_episode() {
        let (subs, _, store) = subs();
        assert!(block_on(subs.subscribe(id(1396))).expect("subscribe"));
        assert_eq!(
            block_on(subs.list()).expect("list"),
            [summary(1396, "Breaking Bad", Some("p1"))]
        );
        let (_, episodes) = stored(&store, 1396).expect("stored");
        assert_eq!(episodes, regular_breaking_bad_episodes());
    }

    #[test]
    fn subscribing_again_keeps_the_first_stored_data() {
        let (subs, metadata, store) = subs();
        assert!(block_on(subs.subscribe(id(1396))).expect("first"));
        *metadata.shows.lock().expect("lock") = vec![Show {
            summary: summary(1396, "Breaking Bad (US)", Some("p2")),
            episodes: vec![episode(1, 1, Some("2008-01-20"))],
        }];
        assert!(!block_on(subs.subscribe(id(1396))).expect("second"));
        assert_eq!(
            block_on(subs.list()).expect("list"),
            [summary(1396, "Breaking Bad", Some("p1"))]
        );
        let (_, episodes) = stored(&store, 1396).expect("stored");
        assert_eq!(episodes, regular_breaking_bad_episodes());
    }

    #[test]
    fn subscribing_to_an_unknown_show_stores_nothing() {
        let (subs, _, _) = subs();
        assert!(matches!(
            block_on(subs.subscribe(id(42))),
            Err(Error::UnknownShow)
        ));
        assert_eq!(block_on(subs.list()).expect("list").len(), 0);
    }

    #[test]
    fn metadata_failure_stores_nothing() {
        let (mut subs, _, store) = subs();
        subs.metadata.fail = true;
        assert!(matches!(
            block_on(subs.subscribe(id(1396))),
            Err(Error::Metadata)
        ));
        assert!(store.rows.lock().expect("lock").is_empty());
    }

    #[test]
    fn store_failures_reach_the_caller_2a() {
        let (mut subs, _, _) = subs();
        subs.store.fail = true;
        assert!(matches!(
            block_on(subs.subscribe(id(1396))),
            Err(Error::Store)
        ));
        assert!(matches!(block_on(subs.list()), Err(Error::Store)));
    }

    #[test]
    fn unsubscribing_removes_only_that_show() {
        let (subs, _, _) = subs();
        block_on(subs.subscribe(id(1396))).expect("bb");
        block_on(subs.subscribe(id(1399))).expect("got");
        block_on(subs.unsubscribe(id(1396))).expect("unsubscribe");
        assert_eq!(
            block_on(subs.list()).expect("list"),
            [summary(1399, "Game of Thrones", None)]
        );
        assert!(matches!(
            block_on(subs.episodes(id(1396))),
            Err(Error::UnknownShow)
        ));
        assert_eq!(
            block_on(subs.episodes(id(1399))).expect("episodes").len(),
            1
        );
    }

    #[test]
    fn unsubscribing_a_show_not_subscribed_is_an_error() {
        let (subs, _, _) = subs();
        assert!(matches!(
            block_on(subs.unsubscribe(id(1396))),
            Err(Error::UnknownShow)
        ));
    }

    fn preload(store: &FakeStore, episodes: Vec<(Episode, bool)>) {
        store
            .rows
            .lock()
            .expect("lock")
            .insert(1396, (summary(1396, "Breaking Bad", None), episodes));
    }

    #[test]
    fn episode_statuses_use_the_library_flag_and_today() {
        let (subs, _, store) = subs();
        let rows = vec![
            (episode(1, 1, Some("2024-06-01")), true),
            (episode(1, 2, Some("2024-06-01")), false),
            (episode(1, 3, Some("2024-06-15")), false),
            (episode(1, 4, Some("2024-06-16")), false),
            (episode(1, 5, None), false),
        ];
        preload(&store, rows.clone());
        let statuses = [
            EpisodeStatus::Library,
            EpisodeStatus::Wanted,
            EpisodeStatus::Wanted,
            EpisodeStatus::NotAired,
            EpisodeStatus::NotAired,
        ];
        let expected: Vec<_> = rows.into_iter().map(|(e, _)| e).zip(statuses).collect();
        assert_eq!(
            block_on(subs.episodes(id(1396))).expect("episodes"),
            expected
        );
    }

    #[test]
    fn one_episode_list_reads_the_clock_once() {
        TICKS.store(0, Ordering::SeqCst);
        let (mut subs, _, store) = subs();
        subs.now = ticking;
        preload(
            &store,
            vec![
                (episode(1, 1, Some("2024-06-16")), false),
                (episode(1, 2, Some("2024-06-16")), false),
            ],
        );
        let listed = block_on(subs.episodes(id(1396))).expect("episodes");
        assert!(listed.iter().all(|(_, s)| *s == EpisodeStatus::NotAired));
        assert_eq!(TICKS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn clock_out_of_range_is_an_error() {
        let (mut subs, _, store) = subs();
        subs.now = far_future;
        preload(&store, vec![(episode(1, 1, None), false)]);
        assert!(matches!(
            block_on(subs.episodes(id(1396))),
            Err(Error::Clock)
        ));
    }

    #[test]
    fn store_failures_reach_the_caller_2b() {
        let (mut subs, _, _) = subs();
        subs.store.fail = true;
        assert!(matches!(
            block_on(subs.unsubscribe(id(1396))),
            Err(Error::Store)
        ));
        assert!(matches!(
            block_on(subs.episodes(id(1396))),
            Err(Error::Store)
        ));
    }

    fn date(text: &str) -> AirDate {
        AirDate::parse(text).expect("date")
    }

    #[test]
    fn tmdb_id_must_be_positive() {
        assert_eq!(TmdbId::new(0), None);
        assert_eq!(TmdbId::new(1396).map(TmdbId::get), Some(1396));
    }

    #[test]
    fn air_date_parses_iso_dates_and_round_trips() {
        for text in [
            "2024-02-29",
            "2000-02-29",
            "0000-01-01",
            "9999-12-31",
            "0999-01-05",
        ] {
            assert_eq!(date(text).to_string(), text);
        }
        let leap = date("2024-02-29");
        assert_eq!((leap.year(), leap.month, leap.day), (2024, 2, 29));
    }

    #[test]
    fn malformed_or_impossible_air_dates_are_refused() {
        for text in [
            "",
            "2024-13-01",
            "2024-00-10",
            "2024-01-00",
            "2024-01-32",
            "2024-1-5",
            "24-01-05",
            "2024/01/05",
            "2024-01-05T00:00",
            "2024-01-05 ",
            "+024-01-05",
            "2023-02-29",
            "2024-02-30",
            "2024-04-31",
            "2100-02-29",
        ] {
            assert_eq!(AirDate::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn air_dates_order_by_calendar() {
        let ordered = ["2023-12-31", "2024-01-01", "2024-01-10", "2024-02-01"].map(date);
        assert!(ordered.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn today_is_the_utc_date_of_the_unix_time() {
        for (secs, expected) in [
            (0, "1970-01-01"),
            (-1, "1969-12-31"),
            (951_782_400, "2000-02-29"),
            (951_868_799, "2000-02-29"),
            (951_868_800, "2000-03-01"),
            (1_735_689_599, "2024-12-31"),
            (4_107_542_399, "2100-02-28"),
            (4_107_542_400, "2100-03-01"),
        ] {
            assert_eq!(
                AirDate::from_unix_secs(secs),
                Some(date(expected)),
                "{secs}"
            );
        }
    }

    #[test]
    fn today_outside_years_0_to_9999_is_none() {
        assert_eq!(
            AirDate::from_unix_secs(-62_167_219_200),
            Some(date("0000-01-01"))
        );
        assert_eq!(
            AirDate::from_unix_secs(253_402_300_799),
            Some(date("9999-12-31"))
        );
        for secs in [-62_167_219_201, 253_402_300_800, i64::MIN, i64::MAX] {
            assert_eq!(AirDate::from_unix_secs(secs), None, "{secs}");
        }
    }

    #[test]
    fn episode_status_prefers_library_then_air_date() {
        let today = date("2024-06-15");
        for (in_library, air_date, expected) in [
            (true, None, EpisodeStatus::Library),
            (true, Some("2024-06-16"), EpisodeStatus::Library),
            (false, None, EpisodeStatus::NotAired),
            (false, Some("2024-06-14"), EpisodeStatus::Wanted),
            (false, Some("2024-06-15"), EpisodeStatus::Wanted),
            (false, Some("2024-06-16"), EpisodeStatus::NotAired),
        ] {
            let air_date = air_date.map(date);
            assert_eq!(
                EpisodeStatus::of(in_library, air_date, today),
                expected,
                "{in_library} {air_date:?}"
            );
        }
    }
}
