//! Shows, their Episodes and the dates that decide what is wanted.

use std::fmt;
use std::num::NonZeroU32;
use std::sync::Arc;

use crate::{
    Downloads, Error, Indexer, InfoHash, Movie, MovieSummary, Person, PersonSummary, TorrentClient,
};

/// A Show's or Movie's TMDB identity; always positive.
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

/// A series' `TheTVDB` identity, as sonarr and `tvshow.nfo` files give it; always positive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TvdbId(NonZeroU32);

impl TvdbId {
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

/// Which Episodes a Show's Subscription wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WantedEpisodes {
    Everything,
    AiringFrom(AirDate),
}

impl WantedEpisodes {
    /// Whether an Episode with this air date aired too early to be wanted. No air date: `false`.
    #[must_use]
    pub fn leaves_out(self, air_date: Option<AirDate>) -> bool {
        match self {
            Self::Everything => false,
            Self::AiringFrom(from) => air_date.is_some_and(|date| date < from),
        }
    }
}

/// Where an Episode stands: in the Library, to look for, not out yet, or Left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpisodeStatus {
    Library,
    Wanted,
    NotAired,
    LeftOut,
}

impl EpisodeStatus {
    /// An Episode aired on `today` already counts as aired; one with no air date has not.
    #[must_use]
    pub fn of(
        in_library: bool,
        air_date: Option<AirDate>,
        today: AirDate,
        wanted: WantedEpisodes,
    ) -> Self {
        if in_library {
            Self::Library
        } else if air_date.is_none_or(|date| date > today) {
            Self::NotAired
        } else if wanted.leaves_out(air_date) {
            Self::LeftOut
        } else {
            Self::Wanted
        }
    }
}

/// Port to the source of Show and Movie data.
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
    /// The query arrives trimmed and non-empty. No match is `Ok` with an empty list.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn search_movies(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Vec<MovieSummary>, Error>> + Send;
    /// Returns `None` when the source has no Movie with this id.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn movie(&self, id: TmdbId) -> impl Future<Output = Result<Option<Movie>, Error>> + Send;
    /// The query arrives trimmed and non-empty. No match is `Ok` with an empty list.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn search_people(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Vec<PersonSummary>, Error>> + Send;
    /// Returns `None` when the source has no Person with this id.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn person(&self, id: TmdbId) -> impl Future<Output = Result<Option<Person>, Error>> + Send;
}

/// Port that finds the TMDB Show a TVDB id names.
pub trait TvdbLookup: Send + Sync + 'static {
    /// Returns `None` when the source knows no Show for this TVDB id.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn show_by_tvdb(
        &self,
        id: TvdbId,
    ) -> impl Future<Output = Result<Option<TmdbId>, Error>> + Send;
}

/// The Show the source has for a TVDB id.
pub(crate) async fn show_by_tvdb(
    metadata: &(impl Metadata + TvdbLookup),
    id: TvdbId,
) -> Result<Option<Show>, Error> {
    match metadata.show_by_tvdb(id).await? {
        Some(id) => metadata.show(id).await,
        None => Ok(None),
    }
}

/// Port that searches Shows by title and first-air year.
pub trait ShowsByYear: Send + Sync + 'static {
    /// Every result the source has for `title` among Shows first aired in `year`.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn shows_by_year(
        &self,
        title: &str,
        year: u16,
    ) -> impl Future<Output = Result<Vec<ShowSummary>, Error>> + Send;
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
    /// The last import failure of the claim in `outcome`; only a `Sent` claim carries one.
    pub import_error: Option<String>,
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
    /// Adds new Episodes and sets title and air date on stored ones, keeping every other state.
    /// `false`, with nothing changed, for a Show that is not stored. Atomic.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written; nothing is changed then.
    fn update_episodes(
        &self,
        id: TmdbId,
        episodes: &[Episode],
    ) -> impl Future<Output = Result<bool, Error>> + Send;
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
    /// `None` if the Show is not stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable date.
    fn wanted_episodes(
        &self,
        id: TmdbId,
    ) -> impl Future<Output = Result<Option<WantedEpisodes>, Error>> + Send;
    /// Sets which Episodes the Show wants; `false` if it is not stored. `AiringFrom` keeps the date
    /// of a Show that already has one. Atomic.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn set_wanted_episodes(
        &self,
        id: TmdbId,
        wanted: WantedEpisodes,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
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
    /// unclaimed. Of concurrent claims, exactly one wins. `false` for a claimed or unknown Episode,
    /// one in the Library or one that is Left out. A won claim starts without an import error.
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
    /// records a `Failed` search at `at` and clears its import error. Any other claim is left as
    /// it was, and so is an Episode already in the Library.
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
    /// Puts the Episode in the Library and clears its import error, only if it is claimed under
    /// `hash` and not in the Library yet; `true` only then. Otherwise `false`, nothing changed.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn mark_imported(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Stores `error` on the Episode only if it is claimed under `hash` and not in the Library.
    /// Any other Episode is left as it was, with `Ok`.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn record_import_failure(
        &self,
        id: TmdbId,
        season: SeasonNumber,
        number: EpisodeNumber,
        hash: &InfoHash,
        error: &str,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// What subscribing did.
#[derive(Debug)]
pub enum Subscribed<F> {
    /// The item is now subscribed. The task searches what is Wanted, and the caller runs it;
    /// `None` if no search started.
    Created(Option<F>),
    /// Already subscribed; the stored data is left as it was.
    Existing,
}

/// Search for Shows, subscribe to them and unsubscribe.
#[derive(Debug)]
pub struct Subscriptions<M, S, I, C> {
    metadata: M,
    store: S,
    downloads: Arc<Downloads<S, I, C>>,
    now: fn() -> i64,
}

impl<M: Metadata, S: ShowStore, I: Indexer, C: TorrentClient> Subscriptions<M, S, I, C> {
    /// `now` supplies the unix time in seconds.
    #[must_use]
    pub fn new(
        metadata: M,
        store: S,
        downloads: Arc<Downloads<S, I, C>>,
        now: fn() -> i64,
    ) -> Self {
        Self {
            metadata,
            store,
            downloads,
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

    /// Subscribes to a Show with its regular Episodes; Specials (season 0) are not kept. A new
    /// Subscription also starts the search of its Wanted Episodes; if that cannot start, the
    /// Subscription stands and a later search retries.
    ///
    /// # Errors
    /// `UnknownShow`, or a metadata or store error; nothing is stored on error.
    pub async fn subscribe(
        &self,
        id: TmdbId,
    ) -> Result<
        Subscribed<impl Future<Output = Result<(), Error>> + Send + 'static + use<M, S, I, C>>,
        Error,
    > {
        let mut show = self.metadata.show(id).await?.ok_or(Error::UnknownShow)?;
        show.episodes.retain(|e| e.season.get() != 0);
        if !self.store.insert_show(&show).await? {
            return Ok(Subscribed::Existing);
        }
        Ok(Subscribed::Created(
            self.downloads.search(id).await.ok().flatten(),
        ))
    }

    /// Lists the subscribed Shows ordered by title, then id.
    ///
    /// # Errors
    /// Returns an error if the store fails.
    pub async fn list(&self) -> Result<Vec<ShowSummary>, Error> {
        self.store.list_shows().await
    }

    /// Refreshes each subscribed Show's Episodes from the metadata source, keeping their state.
    /// A Show the source fails on or no longer has is skipped; the others are still refreshed.
    ///
    /// # Errors
    /// A store error at once, else the first metadata error after every Show was tried.
    pub async fn refresh(&self) -> Result<(), Error> {
        let mut failure = None;
        for summary in self.store.list_shows().await? {
            match self.metadata.show(summary.id).await {
                Ok(Some(show)) => {
                    let episodes: Vec<_> = show
                        .episodes
                        .into_iter()
                        .filter(|e| e.season.get() != 0)
                        .collect();
                    self.store.update_episodes(summary.id, &episodes).await?;
                }
                Ok(None) => {}
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Which Episodes the Show's Subscription wants.
    ///
    /// # Errors
    /// `UnknownShow` if not subscribed, or a store error.
    pub async fn wanted_episodes(&self, id: TmdbId) -> Result<WantedEpisodes, Error> {
        self.store
            .wanted_episodes(id)
            .await?
            .ok_or(Error::UnknownShow)
    }

    /// Leaves out Episodes that aired before today's UTC date. Already on: the date stays.
    ///
    /// # Errors
    /// `UnknownShow` if not subscribed, `Clock` if the clock is out of range, or a store error.
    pub async fn want_new_episodes(&self, id: TmdbId) -> Result<(), Error> {
        let today = AirDate::from_unix_secs((self.now)()).ok_or(Error::Clock)?;
        self.set_wanted(id, WantedEpisodes::AiringFrom(today)).await
    }

    /// Makes every aired Episode not in the Library Wanted again. Starts no search.
    ///
    /// # Errors
    /// `UnknownShow` if not subscribed, or a store error.
    pub async fn want_every_episode(&self, id: TmdbId) -> Result<(), Error> {
        self.set_wanted(id, WantedEpisodes::Everything).await
    }

    async fn set_wanted(&self, id: TmdbId, wanted: WantedEpisodes) -> Result<(), Error> {
        if self.store.set_wanted_episodes(id, wanted).await? {
            Ok(())
        } else {
            Err(Error::UnknownShow)
        }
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
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::fakes::{FakeClient, FakeIndexer, FakeMetadata, FakeStore, hash};
    use crate::{DownloadLink, Release, ReleaseRules, block_on};

    const NOW: i64 = 1_718_452_800;

    fn now() -> i64 {
        NOW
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

    type Subs = Subscriptions<FakeMetadata, FakeStore, FakeIndexer, FakeClient>;

    fn downloads_over(
        store: &FakeStore,
        indexer: &FakeIndexer,
        client: &FakeClient,
    ) -> Arc<Downloads<FakeStore, FakeIndexer, FakeClient>> {
        Arc::new(Downloads::new(
            store.clone(),
            indexer.clone(),
            client.clone(),
            ReleaseRules::default(),
            now,
        ))
    }

    fn subs() -> (Subs, FakeMetadata, FakeStore) {
        let (subs, metadata, store, _, _) = subs_with_ports();
        (subs, metadata, store)
    }

    fn subs_with_ports() -> (Subs, FakeMetadata, FakeStore, FakeIndexer, FakeClient) {
        let metadata = FakeMetadata {
            results: vec![
                summary(1396, "Breaking Bad", Some("p1")),
                summary(1399, "Game of Thrones", None),
            ],
            shows: Arc::new(Mutex::new(vec![breaking_bad(), game_of_thrones()])),
            ..FakeMetadata::default()
        };
        let store = FakeStore::default();
        let indexer = FakeIndexer::default();
        let client = FakeClient::default();
        let downloads = downloads_over(&store, &indexer, &client);
        (
            Subscriptions::new(metadata.clone(), store.clone(), downloads, now),
            metadata,
            store,
            indexer,
            client,
        )
    }

    fn created<F>(subscribed: &Subscribed<F>) -> bool {
        matches!(subscribed, Subscribed::Created(_))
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
        assert!(created(
            &block_on(subs.subscribe(id(1396))).expect("subscribe")
        ));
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
        assert!(created(&block_on(subs.subscribe(id(1396))).expect("first")));
        *metadata.shows.lock().expect("lock") = vec![Show {
            summary: summary(1396, "Breaking Bad (US)", Some("p2")),
            episodes: vec![episode(1, 1, Some("2008-01-20"))],
        }];
        assert!(matches!(
            block_on(subs.subscribe(id(1396))),
            Ok(Subscribed::Existing)
        ));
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
            block_on(subs.downloads.episodes(id(1396))),
            Err(Error::UnknownShow)
        ));
        assert_eq!(
            block_on(subs.downloads.episodes(id(1399)))
                .expect("episodes")
                .len(),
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

    #[test]
    fn store_failures_reach_the_caller_2b() {
        let (mut subs, _, _) = subs();
        subs.store.fail = true;
        assert!(matches!(
            block_on(subs.unsubscribe(id(1396))),
            Err(Error::Store)
        ));
        let downloads =
            downloads_over(&subs.store, &FakeIndexer::default(), &FakeClient::default());
        assert!(matches!(
            block_on(downloads.episodes(id(1396))),
            Err(Error::Store)
        ));
    }

    fn offer_both(indexer: &FakeIndexer) {
        let mut results = indexer.results.lock().expect("lock");
        for number in [1, 2] {
            let release = Release {
                title: format!("Breaking.Bad.S01E0{number}.1080p.WEB"),
                size: 1_000_000_000,
                seeders: 5,
                link: DownloadLink::new(number.to_string()),
            };
            results.insert((1, number), vec![release]);
        }
    }

    fn added(client: &FakeClient) -> Vec<InfoHash> {
        let adds = client.adds.lock().expect("lock");
        adds.iter().map(|t| t.hash.clone()).collect()
    }

    fn task_of<F>(subscribed: Subscribed<F>) -> F {
        match subscribed {
            Subscribed::Created(Some(task)) => task,
            _ => unreachable!("subscribing started a search"),
        }
    }

    #[test]
    fn subscribing_searches_the_wanted_episodes() {
        let (subs, _, _, indexer, client) = subs_with_ports();
        offer_both(&indexer);
        let task = task_of(block_on(subs.subscribe(id(1396))).expect("subscribe"));
        block_on(task).expect("run");
        assert_eq!(added(&client), [hash(1), hash(2)]);
        let queried: Vec<_> = indexer
            .queries
            .lock()
            .expect("lock")
            .iter()
            .map(|q| (q.2.get(), q.3.get()))
            .collect();
        assert_eq!(queried, [(1, 1), (1, 2)]);
    }

    #[test]
    fn subscribing_again_starts_no_search() {
        let (subs, _, _, indexer, _) = subs_with_ports();
        let task = task_of(block_on(subs.subscribe(id(1396))).expect("first"));
        block_on(task).expect("run");
        let before = indexer.queries.lock().expect("lock").len();
        assert!(matches!(
            block_on(subs.subscribe(id(1396))),
            Ok(Subscribed::Existing)
        ));
        assert_eq!(indexer.queries.lock().expect("lock").len(), before);
    }

    #[test]
    fn unsubscribe_makes_no_torrent_client_call() {
        let (subs, _, _, indexer, client) = subs_with_ports();
        offer_both(&indexer);
        let task = task_of(block_on(subs.subscribe(id(1396))).expect("subscribe"));
        block_on(task).expect("run");
        let (adds, progress) = (
            added(&client).len(),
            client.progress_calls.lock().expect("lock").len(),
        );
        block_on(subs.unsubscribe(id(1396))).expect("unsubscribe");
        assert_eq!(added(&client).len(), adds);
        assert_eq!(client.progress_calls.lock().expect("lock").len(), progress);
    }

    #[test]
    fn subscribe_and_search_now_together_send_one_add_per_episode() {
        let (subs, _, _, indexer, client) = subs_with_ports();
        offer_both(&indexer);
        let a = task_of(block_on(subs.subscribe(id(1396))).expect("subscribe"));
        assert!(
            block_on(subs.downloads.search(id(1396)))
                .expect("search")
                .is_none()
        );
        block_on(a).expect("run");
        assert_eq!(added(&client), [hash(1), hash(2)]);

        let (subs, _, store, indexer, client) = subs_with_ports();
        offer_both(&indexer);
        let a = task_of(block_on(subs.subscribe(id(1396))).expect("subscribe"));
        let other = downloads_over(&store, &indexer, &client);
        let b = block_on(other.search(id(1396)))
            .expect("search")
            .expect("separate instance starts");
        block_on(a).expect("run a");
        block_on(b).expect("run b");
        assert_eq!(added(&client), [hash(1), hash(2)]);
    }

    fn date(text: &str) -> AirDate {
        AirDate::parse(text).expect("date")
    }

    #[test]
    fn tvdb_id_zero_is_not_an_id() {
        assert_eq!(TvdbId::new(0), None);
        assert_eq!(TvdbId::new(121_361).map(TvdbId::get), Some(121_361));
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
                EpisodeStatus::of(in_library, air_date, today, WantedEpisodes::Everything),
                expected,
                "{in_library} {air_date:?}"
            );
        }
    }

    #[test]
    fn episode_aired_before_the_shows_date_is_left_out() {
        let today = date("2024-06-15");
        let wanted = WantedEpisodes::AiringFrom(date("2024-06-10"));
        for (in_library, air_date, expected) in [
            (false, Some("2024-06-09"), EpisodeStatus::LeftOut),
            (false, Some("2024-06-10"), EpisodeStatus::Wanted),
            (false, Some("2024-06-15"), EpisodeStatus::Wanted),
            (false, Some("2024-06-16"), EpisodeStatus::NotAired),
            (false, None, EpisodeStatus::NotAired),
            (true, Some("2024-06-09"), EpisodeStatus::Library),
        ] {
            let air_date = air_date.map(date);
            assert_eq!(
                EpisodeStatus::of(in_library, air_date, today, wanted),
                expected,
                "{in_library} {air_date:?}"
            );
        }
    }

    fn refresh_state_of(store: &FakeStore, id_: u32) -> Vec<(Episode, bool)> {
        stored(store, id_).expect("stored").1
    }

    #[test]
    fn refresh_adds_new_seasons_and_episodes_and_changes_air_dates() {
        let (subs, metadata, store) = subs();
        block_on(subs.subscribe(id(1396))).expect("subscribe");
        {
            let mut shows = metadata.shows.lock().expect("lock");
            let episodes = &mut shows[0].episodes;
            episodes.push(episode(3, 1, Some("2010-03-21")));
            episodes.retain(|e| (e.season.get(), e.number.get()) != (1, 2));
            episodes.push(episode(1, 2, Some("2008-02-03")));
        }
        block_on(subs.refresh()).expect("refresh");
        let episodes = refresh_state_of(&store, 1396);
        assert!(episodes.contains(&(episode(3, 1, Some("2010-03-21")), false)));
        assert!(episodes.contains(&(episode(1, 2, Some("2008-02-03")), false)));
        assert_eq!(episodes.len(), 4);
    }

    #[test]
    fn refresh_keeps_library_and_search_state() {
        let (subs, metadata, store) = subs();
        block_on(subs.subscribe(id(1396))).expect("subscribe");
        let (s1, e1, e2, s2) = (
            SeasonNumber::new(1),
            EpisodeNumber::new(1),
            EpisodeNumber::new(2),
            SeasonNumber::new(2),
        );
        block_on(store.claim_download(id(1396), s1, e1, &hash(1), NOW)).expect("claim");
        block_on(store.mark_imported(id(1396), s1, e1, &hash(1))).expect("import");
        block_on(store.claim_download(id(1396), s1, e2, &hash(2), NOW)).expect("claim");
        let not_found = LastSearch {
            at: NOW,
            outcome: SearchOutcome::NotFound,
            import_error: None,
        };
        block_on(store.record_search(id(1396), s2, e1, &not_found)).expect("record");
        let searches_before = store.searches.lock().expect("lock").clone();
        metadata.shows.lock().expect("lock")[0]
            .episodes
            .push(episode(3, 1, None));

        block_on(subs.refresh()).expect("refresh");

        let episodes = refresh_state_of(&store, 1396);
        let in_library: Vec<_> = episodes.iter().map(|(_, lib)| *lib).collect();
        assert_eq!(in_library, [true, false, false, false]);
        assert_eq!(*store.searches.lock().expect("lock"), searches_before);
    }

    #[test]
    fn refresh_skips_specials() {
        let (subs, metadata, store) = subs();
        block_on(subs.subscribe(id(1396))).expect("subscribe");
        {
            let mut shows = metadata.shows.lock().expect("lock");
            shows[0].episodes.push(episode(0, 2, Some("2010-01-01")));
            shows[0].episodes.push(episode(3, 1, None));
        }
        block_on(subs.refresh()).expect("refresh");
        let episodes = refresh_state_of(&store, 1396);
        assert!(episodes.iter().any(|(e, _)| e.season.get() == 3));
        assert!(episodes.iter().all(|(e, _)| e.season.get() != 0));
    }

    #[test]
    fn refresh_continues_past_a_show_tmdb_fails_on_and_reports_it() {
        let (mut subs, metadata, store) = subs();
        block_on(subs.subscribe(id(1396))).expect("bb");
        block_on(subs.subscribe(id(1399))).expect("got");
        metadata.calls.lock().expect("lock").clear();
        subs.metadata.fail_ids = vec![1396];
        metadata.shows.lock().expect("lock")[1]
            .episodes
            .push(episode(2, 1, None));
        let result = block_on(subs.refresh());
        assert!(matches!(result, Err(Error::Metadata)));
        assert_eq!(*metadata.calls.lock().expect("lock"), [id(1396), id(1399)]);
        assert_eq!(refresh_state_of(&store, 1399).len(), 2);
    }

    #[test]
    fn refresh_leaves_shows_tmdb_no_longer_has() {
        let (mut subs, metadata, store) = subs();
        block_on(subs.subscribe(id(1396))).expect("bb");
        block_on(subs.subscribe(id(1399))).expect("got");
        let before = stored(&store, 1396);
        {
            let mut shows = metadata.shows.lock().expect("lock");
            shows.remove(0);
            shows[0].episodes.push(episode(2, 1, None));
        }
        block_on(subs.refresh()).expect("refresh");
        assert_eq!(stored(&store, 1396), before);
        assert_eq!(refresh_state_of(&store, 1399).len(), 2);
        metadata.shows.lock().expect("lock").clear();
        subs.store.fail_updates = true;
        block_on(subs.refresh()).expect("no update for a Show TMDB lacks");
    }

    #[test]
    fn refresh_store_failure_reaches_the_caller() {
        let (mut subs, _, _) = subs();
        block_on(subs.subscribe(id(1396))).expect("subscribe");
        subs.store.fail_updates = true;
        assert!(matches!(block_on(subs.refresh()), Err(Error::Store)));
    }

    /// Five days after `NOW`, 2024-06-20.
    fn later() -> i64 {
        NOW + 5 * 86_400
    }

    fn subscribed() -> Subs {
        let (subs, _, _) = subs();
        block_on(subs.subscribe(id(1396))).expect("subscribe");
        subs
    }

    fn wanted(subs: &Subs) -> WantedEpisodes {
        block_on(subs.wanted_episodes(id(1396))).expect("wanted")
    }

    fn from(day: &str) -> WantedEpisodes {
        WantedEpisodes::AiringFrom(date(day))
    }

    #[test]
    fn switching_to_new_episodes_only_dates_the_show_today() {
        let subs = subscribed();
        block_on(subs.want_new_episodes(id(1396))).expect("switch");
        assert_eq!(wanted(&subs), from("2024-06-15"));
    }

    #[test]
    fn switching_again_on_a_later_day_keeps_the_first_date() {
        let mut subs = subscribed();
        block_on(subs.want_new_episodes(id(1396))).expect("first");
        subs.now = later;
        block_on(subs.want_new_episodes(id(1396))).expect("again");
        assert_eq!(wanted(&subs), from("2024-06-15"));
    }

    #[test]
    fn switching_to_everything_and_back_uses_the_new_day() {
        let mut subs = subscribed();
        block_on(subs.want_new_episodes(id(1396))).expect("first");
        block_on(subs.want_every_episode(id(1396))).expect("everything");
        subs.now = later;
        block_on(subs.want_new_episodes(id(1396))).expect("back");
        assert_eq!(wanted(&subs), from("2024-06-20"));
    }

    #[test]
    fn everything_makes_left_out_episodes_wanted() {
        let subs = subscribed();
        let statuses = || {
            let rows = block_on(subs.downloads.episodes(id(1396))).expect("episodes");
            rows.into_iter().map(|row| row.1).collect::<Vec<_>>()
        };
        block_on(subs.want_new_episodes(id(1396))).expect("new only");
        let left_out = EpisodeStatus::LeftOut;
        assert_eq!(statuses(), [left_out, left_out, EpisodeStatus::NotAired]);
        block_on(subs.want_every_episode(id(1396))).expect("everything");
        let wanted = EpisodeStatus::Wanted;
        assert_eq!(statuses(), [wanted, wanted, EpisodeStatus::NotAired]);
    }

    #[test]
    fn switching_an_unknown_show_is_an_error() {
        let (subs, _, _) = subs();
        for result in [
            block_on(subs.want_new_episodes(id(1396))),
            block_on(subs.want_every_episode(id(1396))),
            block_on(subs.wanted_episodes(id(1396))).map(|_| ()),
        ] {
            assert!(matches!(result, Err(Error::UnknownShow)), "{result:?}");
        }
    }

    #[test]
    fn switching_with_a_clock_out_of_range_changes_nothing() {
        let mut subs = subscribed();
        subs.now = || i64::MAX;
        let result = block_on(subs.want_new_episodes(id(1396)));
        assert!(matches!(result, Err(Error::Clock)), "{result:?}");
        assert_eq!(wanted(&subs), WantedEpisodes::Everything);
    }
}
