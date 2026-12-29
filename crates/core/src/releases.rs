//! Releases found by an indexer, the rules that rank them, and the ports around them.

use std::cmp::Reverse;
use std::fmt;

use crate::Error;
use crate::imports::DownloadedFile;
use crate::movies::Movie;
use crate::music::MusicBrainzId;
use crate::shows::{EpisodeNumber, SeasonNumber, ShowSummary, TmdbId};

/// A video resolution such as 1080p, stored as its height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolution(u16);

impl Resolution {
    /// Accepts 3 or 4 digits followed by `p`, ignoring case.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let digits = s.strip_suffix(['p', 'P'])?;
        if !(3..=4).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok().map(Self)
    }

    fn in_title(title: &str) -> Option<Self> {
        tokens(title).find_map(Self::parse)
    }
}

impl fmt::Display for Resolution {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}p", self.0)
    }
}

/// An audio format a Release title can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Flac,
    Mp3At320,
}

const MP3_320: [&str; 3] = ["320", "320k", "320kbps"];

impl AudioFormat {
    /// Accepts `flac` or `mp3-320`, ignoring case.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("flac") {
            Some(Self::Flac)
        } else if s.eq_ignore_ascii_case("mp3-320") {
            Some(Self::Mp3At320)
        } else {
            None
        }
    }

    /// `Flac` if a token is `flac`; else `Mp3At320` if a token is `mp3` and one is `320`,
    /// `320k` or `320kbps`; ignoring case.
    fn in_title(title: &str) -> Option<Self> {
        let has = |word: &str| tokens(title).any(|t| t.eq_ignore_ascii_case(word));
        if has("flac") {
            Some(Self::Flac)
        } else if has("mp3") && MP3_320.iter().any(|w| has(w)) {
            Some(Self::Mp3At320)
        } else {
            None
        }
    }
}

fn tokens(title: &str) -> impl Iterator<Item = &str> {
    title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
}

/// True when a whole token of `title` is `S<season>E<number>`, compared numerically.
fn matches_episode(title: &str, season: SeasonNumber, number: EpisodeNumber) -> bool {
    tokens(title).any(|t| season_episode(t) == Some((season.get(), number.get())))
}

/// `s` as a number, if it is only digits and fits.
fn digits(s: &str) -> Option<u16> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

fn season_episode(token: &str) -> Option<(u16, u16)> {
    let rest = token.strip_prefix(['s', 'S'])?;
    let (season, episode) = rest.split_once(['e', 'E'])?;
    Some((digits(season)?, digits(episode)?))
}

/// Words that can stand before an Episode number, longest first so a prefix strips whole.
const EPISODE_WORDS: [&str; 5] = ["episodes", "episode", "eps", "ep", "e"];

/// True for a normalised token that starts like `1181`, `e1181`, `ep1181` or `s01e1181`, alone or
/// followed by a version, another Episode or `end`; false for `1080p`, `10bit` or `1920x1080`.
fn numbers_an_episode(token: &str) -> bool {
    let digit = |c: char| c.is_ascii_digit();
    let episode = token
        .strip_prefix('s')
        .map_or(token, |t| t.trim_start_matches(digit));
    let number = EPISODE_WORDS
        .iter()
        .find_map(|word| episode.strip_prefix(word))
        .unwrap_or(episode);
    let rest = number.trim_start_matches(digit);
    rest.len() < number.len() && (rest.is_empty() || rest.starts_with(['v', 'e']))
}

/// The ASCII [`words`] of `title`.
// ponytail: accented titles split into tokens, so they never match.
fn normalise(title: &str) -> Vec<String> {
    words(title, |c| c.is_ascii_alphanumeric())
}

/// Lowercase words of `title`, made of the characters `in_word` accepts. Apostrophes vanish,
/// `&` reads as `and`.
fn words(title: &str, in_word: fn(char) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for c in title.chars() {
        if c == '\'' || c == '’' {
            continue;
        }
        if in_word(c) {
            word.extend(c.to_lowercase());
            continue;
        }
        if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if c == '&' {
            out.push("and".to_owned());
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// A Show's title as releases spell it, plus the words that tell same-titled Shows apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowName {
    name: Vec<String>,
    /// Like `name`, keeping non-ASCII words.
    words: Vec<String>,
    qualifiers: Vec<String>,
}

impl ShowName {
    #[must_use]
    pub fn new(show: &ShowSummary) -> Self {
        let mut qualifiers = Vec::new();
        if let Some(date) = show.first_air_date {
            qualifiers.push(format!("{:04}", date.year()));
        }
        if let Some(country) = &show.origin_country {
            qualifiers.push(country.as_str().to_owned());
            if country.as_str() == "gb" {
                qualifiers.push("uk".to_owned());
            }
        }
        let unqualified = |mut name: Vec<String>| {
            while name.len() > 1 && name.last().is_some_and(|t| qualifiers.contains(t)) {
                name.pop();
            }
            name
        };
        Self {
            name: unqualified(normalise(&show.title)),
            words: unqualified(words(&show.title, char::is_alphanumeric)),
            qualifiers,
        }
    }

    /// The release title starts with the name, then only qualifiers, then an `SxxEyy` token.
    fn matches(&self, title: &str) -> bool {
        let tokens = normalise(title);
        let Some(episode) = tokens.iter().position(|t| season_episode(t).is_some()) else {
            return false;
        };
        let n = self.name.len();
        n <= episode
            && tokens[..n] == self.name[..]
            && tokens[n..episode]
                .iter()
                .all(|t| self.qualifiers.contains(t))
    }

    /// Like [`Self::matches`] for one Episode of a Show whose numbers run on. The title may start
    /// with one `[group]`; it is also tried whole, as a Show's own title can start with a bracket.
    fn matches_number(&self, title: &str, season: SeasonNumber, number: EpisodeNumber) -> bool {
        let after_group = title
            .trim_start()
            .strip_prefix('[')
            .and_then(|t| t.split_once(']'))
            .map(|(_, rest)| rest);
        self.leads_to_number(title, season, number)
            || after_group.is_some_and(|rest| self.leads_to_number(rest, season, number))
    }

    /// The name, then only qualifiers, then `number`, bare or under season 1 or its own.
    /// Refused if the numbers around it may make a range of Episodes.
    fn leads_to_number(&self, title: &str, season: SeasonNumber, number: EpisodeNumber) -> bool {
        let tokens = words(title, char::is_alphanumeric);
        let Some(rest) = tokens.strip_prefix(self.words.as_slice()) else {
            return false;
        };
        let skipped = rest.iter().take_while(|t| self.qualifiers.contains(t));
        let (skipped, rest) = rest.split_at(skipped.count());
        let mut rest = rest.iter();
        let found = rest.next().is_some_and(|t| match season_episode(t) {
            Some((s, n)) => (s == 1 || s == season.get()) && n == number.get(),
            // A smaller number right before it may start a range of Episodes.
            None => {
                digits(t) == Some(number.get())
                    && skipped
                        .last()
                        .and_then(|q| digits(q))
                        .is_none_or(|q| q >= number.get())
            }
        });
        let connectors = ["and", "to", "through", "thru"];
        // Only the ASCII part of a token can number an Episode, as in `第1181話`.
        let next = rest
            .map(|t| t.trim_matches(|c: char| !c.is_ascii()))
            .find(|t| !t.is_empty() && !connectors.contains(t) && !EPISODE_WORDS.contains(t));
        !self.words.is_empty() && found && next.is_none_or(|t| !numbers_an_episode(t))
    }
}

/// A Movie's title as releases spell it, followed by its release year.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieName {
    name: Vec<String>,
    year: String,
}

impl MovieName {
    /// `None` without a release year or a matchable title, which would let any release match.
    #[must_use]
    pub fn new(movie: &Movie) -> Option<Self> {
        let name = normalise(&movie.summary.title);
        if name.is_empty() {
            return None;
        }
        Some(Self {
            name,
            year: format!("{:04}", movie.year()?),
        })
    }

    /// The release title starts with the name, immediately followed by the year.
    fn matches(&self, title: &str) -> bool {
        let tokens = normalise(title);
        let n = self.name.len();
        tokens.get(..n) == Some(&self.name[..]) && tokens.get(n) == Some(&self.year)
    }
}

/// An Album's Artist and title as releases spell them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumName {
    artist: Vec<String>,
    title: Vec<String>,
}

impl AlbumName {
    /// `None` if the Artist name or the title has no matchable word, which would let any
    /// release match.
    #[must_use]
    pub fn new(artist: &str, title: &str) -> Option<Self> {
        let artist = normalise(artist);
        let title = normalise(title);
        if artist.is_empty() || title.is_empty() {
            return None;
        }
        Some(Self { artist, title })
    }

    /// The release title starts with the Artist's name, immediately followed by the Album title.
    fn matches(&self, release: &str) -> bool {
        let t = normalise(release);
        let a = self.artist.len();
        t.get(..a) == Some(&self.artist[..])
            && t.get(a..a + self.title.len()) == Some(&self.title[..])
    }
}

/// A torrent's info hash: 40 hex digits, stored lowercase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoHash(String);

impl InfoHash {
    /// Returns `None` unless `s` is 40 hex digits.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        (s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| Self(s.to_ascii_lowercase()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Where to fetch a Release. The URL can carry the indexer's API key, so `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct DownloadLink(String);

impl DownloadLink {
    #[must_use]
    pub fn new(link: impl Into<String>) -> Self {
        Self(link.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DownloadLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DownloadLink(<redacted>)")
    }
}

/// One torrent an indexer offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub title: String,
    /// Size in bytes.
    pub size: u64,
    pub seeders: u32,
    pub link: DownloadLink,
}

/// A torrent the client can add: its info hash and where its metadata comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Torrent {
    pub hash: InfoHash,
    pub source: TorrentSource,
}

/// A magnet link, or the bytes of a `.torrent` file. Both can embed a key-bearing announce
/// URL, so `Debug` hides them.
#[derive(Clone, PartialEq, Eq)]
pub enum TorrentSource {
    Magnet(DownloadLink),
    File(Vec<u8>),
}

impl fmt::Debug for TorrentSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Magnet(_) => f.write_str("Magnet(<redacted>)"),
            Self::File(bytes) => write!(f, "File({} bytes)", bytes.len()),
        }
    }
}

/// The Episode to look for; the indexer adapter builds its own query strings from it.
#[derive(Debug, Clone, Copy)]
pub struct EpisodeQuery<'a> {
    pub show: TmdbId,
    pub title: &'a str,
    pub season: SeasonNumber,
    pub number: EpisodeNumber,
    /// Search by title and number alone, for a Show whose numbers run on.
    pub by_number: bool,
}

/// The Movie to look for; the indexer adapter builds its own query strings from it.
#[derive(Debug, Clone, Copy)]
pub struct MovieQuery<'a> {
    pub movie: TmdbId,
    pub title: &'a str,
    pub year: u16,
}

/// The Album to look for; the indexer adapter builds its own query string from it.
#[derive(Debug, Clone, Copy)]
pub struct AlbumQuery<'a> {
    pub album: &'a MusicBrainzId,
    pub artist: &'a str,
    pub title: &'a str,
}

/// Which Release to download: sizes up to `max_size` bytes, preferred resolution, then fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReleaseRules {
    pub preferred: Resolution,
    pub fallback: Resolution,
    pub max_size: u64,
}

impl Default for ReleaseRules {
    fn default() -> Self {
        Self {
            preferred: Resolution(1080),
            fallback: Resolution(720),
            max_size: 2 * 1024 * 1024 * 1024,
        }
    }
}

impl ReleaseRules {
    /// Ranks the Episode's Releases at the preferred resolution, then the fallback one, most
    /// seeders first. Ties keep the listing order. Other or too large Releases are left out.
    #[must_use]
    pub fn rank<'a>(
        &self,
        show: &ShowName,
        season: SeasonNumber,
        number: EpisodeNumber,
        releases: &'a [Release],
    ) -> Vec<&'a Release> {
        self.rank_matching(releases, |title| {
            show.matches(title) && matches_episode(title, season, number)
        })
    }

    /// Like [`Self::rank`], for a Show whose numbers run on across seasons.
    pub(crate) fn rank_by_number<'a>(
        &self,
        show: &ShowName,
        season: SeasonNumber,
        number: EpisodeNumber,
        releases: &'a [Release],
    ) -> Vec<&'a Release> {
        self.rank_matching(releases, |title| show.matches_number(title, season, number))
    }

    /// Like [`Self::rank`], for a Movie: the title carries the name, then the year.
    #[must_use]
    pub fn rank_movie<'a>(&self, movie: &MovieName, releases: &'a [Release]) -> Vec<&'a Release> {
        self.rank_matching(releases, |title| movie.matches(title))
    }

    fn rank_matching<'a>(
        &self,
        releases: &'a [Release],
        matches: impl Fn(&str) -> bool,
    ) -> Vec<&'a Release> {
        let wanted = [Some(self.preferred), Some(self.fallback)];
        let mut ranked: Vec<_> = releases
            .iter()
            .filter(|r| r.size <= self.max_size)
            .filter(|r| matches(&r.title))
            .filter(|r| wanted.contains(&Resolution::in_title(&r.title)))
            .collect();
        ranked.sort_by_cached_key(|r| {
            let fallback = Resolution::in_title(&r.title) != Some(self.preferred);
            (fallback, Reverse(r.seeders))
        });
        ranked
    }
}

/// Which Album Release to download: the preferred format, else the fallback one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlbumRules {
    pub preferred: AudioFormat,
    pub fallback: AudioFormat,
}

impl Default for AlbumRules {
    fn default() -> Self {
        Self {
            preferred: AudioFormat::Flac,
            fallback: AudioFormat::Mp3At320,
        }
    }
}

impl AlbumRules {
    /// Ranks the Album's Releases in the preferred format, then the fallback one, most
    /// seeders first. Ties keep the listing order. Other Albums and formats are left out.
    #[must_use]
    pub fn rank<'a>(self, album: &AlbumName, releases: &'a [Release]) -> Vec<&'a Release> {
        let wanted = [Some(self.preferred), Some(self.fallback)];
        let mut ranked: Vec<_> = releases
            .iter()
            .filter(|r| album.matches(&r.title))
            .filter(|r| wanted.contains(&AudioFormat::in_title(&r.title)))
            .collect();
        ranked.sort_by_cached_key(|r| {
            let fallback = AudioFormat::in_title(&r.title) != Some(self.preferred);
            (fallback, Reverse(r.seeders))
        });
        ranked
    }
}

/// Why `TorrentClient::add` failed. Only `Rejected` proves the torrent was not added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddError {
    /// The client answered with a definite failure.
    #[error("torrent client rejected the torrent")]
    Rejected,
    /// A transport error, timeout or unreadable reply: the torrent may have been added.
    #[error("torrent client gave no usable answer")]
    Unknown,
}

/// Port to a torrent indexer.
pub trait Indexer: Send + Sync + 'static {
    /// # Errors
    /// Returns [`Error::Indexer`] if the indexer cannot be searched.
    fn search(
        &self,
        query: &EpisodeQuery<'_>,
    ) -> impl Future<Output = Result<Vec<Release>, Error>> + Send;
    /// # Errors
    /// Returns [`Error::Indexer`] if the indexer cannot be searched.
    fn search_movie(
        &self,
        query: &MovieQuery<'_>,
    ) -> impl Future<Output = Result<Vec<Release>, Error>> + Send;
    /// # Errors
    /// Returns [`Error::Indexer`] if the indexer cannot be searched.
    fn search_album(
        &self,
        query: &AlbumQuery<'_>,
    ) -> impl Future<Output = Result<Vec<Release>, Error>> + Send;
    /// # Errors
    /// Returns [`Error::Indexer`] if the torrent cannot be fetched or its hash read.
    fn torrent(&self, link: &DownloadLink) -> impl Future<Output = Result<Torrent, Error>> + Send;
}

/// Port to a torrent client.
pub trait TorrentClient: Send + Sync + 'static {
    /// # Errors
    /// Returns [`AddError::Rejected`] if the client refused the torrent, and
    /// [`AddError::Unknown`] if the outcome is unknown, so the torrent may be added.
    fn add(&self, torrent: &Torrent) -> impl Future<Output = Result<(), AddError>> + Send;
    /// Percent done (0 to 100) for each of the given torrents the client knows.
    ///
    /// # Errors
    /// Returns [`Error::TorrentClient`] if the client cannot be queried.
    fn progress(
        &self,
        hashes: &[InfoHash],
    ) -> impl Future<Output = Result<Vec<(InfoHash, u8)>, Error>> + Send;
    /// The completed files of a download, with absolute paths this process can read.
    ///
    /// # Errors
    /// Returns [`Error::TorrentClient`] for an unknown hash or any client failure.
    fn files(
        &self,
        hash: &InfoHash,
    ) -> impl Future<Output = Result<Vec<DownloadedFile>, Error>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    fn release(title: &str, size: u64, seeders: u32) -> Release {
        Release {
            title: title.to_owned(),
            size,
            seeders,
            link: DownloadLink::new("magnet:?xt=urn:btih:x"),
        }
    }

    fn name(title: &str, first_air: Option<&str>, country: Option<&str>) -> ShowName {
        ShowName::new(&ShowSummary {
            id: TmdbId::new(1).expect("id"),
            title: title.to_owned(),
            first_air_date: first_air.map(|d| crate::AirDate::parse(d).expect("date")),
            poster_url: None,
            origin_country: country.map(|c| crate::CountryCode::parse(c).expect("country")),
        })
    }

    fn pick<'a>(rules: &ReleaseRules, releases: &'a [Release]) -> Option<&'a str> {
        pick_for(&name("Show", None, None), rules, releases)
    }

    fn pick_for<'a>(
        show: &ShowName,
        rules: &ReleaseRules,
        releases: &'a [Release],
    ) -> Option<&'a str> {
        rules
            .rank(show, SeasonNumber::new(1), EpisodeNumber::new(2), releases)
            .first()
            .map(|r| r.title.as_str())
    }

    fn movie(title: &str, release: Option<&str>, physical: Option<&str>) -> Movie {
        let date = |d: &str| crate::AirDate::parse(d).expect("date");
        Movie {
            summary: crate::MovieSummary {
                id: TmdbId::new(1).expect("id"),
                title: title.to_owned(),
                release_date: release.map(date),
                poster_url: None,
            },
            digital_release: None,
            physical_release: physical.map(date),
        }
    }

    fn pick_movie<'a>(
        title: &str,
        year: &str,
        rules: &ReleaseRules,
        releases: &'a [Release],
    ) -> Option<&'a str> {
        let name = MovieName::new(&movie(title, Some(year), None)).expect("year");
        rules
            .rank_movie(&name, releases)
            .first()
            .map(|r| r.title.as_str())
    }

    #[test]
    fn movie_release_must_carry_the_title_then_the_year() {
        let rs = [
            release("Dune.1984.1080p", 1, 9),
            release("Dune.Part.Two.2024.1080p", 1, 9),
            release("Dune.1080p", 1, 9),
            release("Dune.2021.1080p", 1, 1),
        ];
        let rules = ReleaseRules::default();
        assert_eq!(
            pick_movie("Dune", "2021-10-22", &rules, &rs),
            Some("Dune.2021.1080p")
        );
        assert_eq!(pick_movie("Dune", "2021-10-22", &rules, &rs[..3]), None);
    }

    #[test]
    fn movie_year_may_be_parenthesised() {
        let rs = [release("Dune (2021) [1080p]", 1, 1)];
        assert_eq!(
            pick_movie("Dune", "2021-10-22", &ReleaseRules::default(), &rs),
            Some("Dune (2021) [1080p]")
        );
    }

    #[test]
    fn movie_rules_match_episode_rules() {
        fn pick(rs: &[Release]) -> Option<&str> {
            let rules = ReleaseRules {
                max_size: 100,
                ..ReleaseRules::default()
            };
            pick_movie("Dune", "2021-10-22", &rules, rs)
        }
        let hd = release("Dune.2021.1080p.A", 1, 5);
        let sd = release("Dune.2021.720p", 1, 500);
        assert_eq!(pick(&[sd.clone(), hd]), Some("Dune.2021.1080p.A"));
        assert_eq!(pick(&[sd]), Some("Dune.2021.720p"));
        assert_eq!(pick(&[release("Dune.2021.1080p", 101, 50)]), None);
        assert_eq!(
            pick(&[release("Dune.2021.1080p", 100, 1)]),
            Some("Dune.2021.1080p")
        );
        let ties = [
            release("Dune.2021.1080p.A", 1, 7),
            release("Dune.2021.1080p.B", 1, 9),
            release("Dune.2021.1080p.C", 1, 9),
        ];
        assert_eq!(pick(&ties), Some("Dune.2021.1080p.B"));
    }

    #[test]
    fn movie_name_needs_a_year() {
        assert_eq!(MovieName::new(&movie("Dune", None, None)), None);
        assert_eq!(MovieName::new(&movie("…", Some("2021-10-22"), None)), None);
        let physical = MovieName::new(&movie("Dune", None, Some("2021-11-02"))).expect("year");
        let rs = [
            release("Dune.2022.1080p", 1, 9),
            release("Dune.2021.1080p", 1, 1),
        ];
        let ranked = ReleaseRules::default().rank_movie(&physical, &rs);
        assert_eq!(
            ranked.first().map(|r| r.title.as_str()),
            Some("Dune.2021.1080p")
        );
    }

    #[test]
    fn movie_name_must_be_followed_by_the_year() {
        let rs = [
            release("It.Comes.At.Night.2017.1080p", 1, 9),
            release("Mother.2017.1080p", 1, 9),
            release("It.2017.1080p", 1, 1),
        ];
        let rules = ReleaseRules::default();
        assert_eq!(
            pick_movie("It", "2017-09-06", &rules, &rs),
            Some("It.2017.1080p")
        );
        assert_eq!(pick_movie("It", "2017-09-06", &rules, &rs[..2]), None);
    }

    #[test]
    fn numeric_titles_keep_their_year() {
        let rules = ReleaseRules::default();
        for (title, year, release_title) in [
            ("1917", "2019-12-10", "1917.2019.1080p"),
            (
                "Blade Runner 2049",
                "2017-10-04",
                "Blade.Runner.2049.2017.720p",
            ),
        ] {
            let rs = [release(release_title, 1, 1)];
            assert_eq!(
                pick_movie(title, year, &rules, &rs),
                Some(release_title),
                "{title}"
            );
        }
    }

    #[test]
    fn the_office_us_and_uk_are_not_confused() {
        let us = name("The Office", Some("2005-03-24"), Some("US"));
        let uk = name("The Office", Some("2001-07-09"), Some("GB"));
        for (title, in_us, in_uk) in [
            ("The.Office.US.S01E01.720p", true, false),
            ("The.Office.UK.S01E01", false, true),
            ("The.Office.2005.S01E01", true, false),
            ("The.Office.S01E01", true, true),
        ] {
            assert_eq!(us.matches(title), in_us, "us {title}");
            assert_eq!(uk.matches(title), in_uk, "uk {title}");
        }
    }

    #[test]
    fn show_title_qualifier_is_optional_in_the_release() {
        let show = name("The Office (US)", None, Some("us"));
        assert!(show.matches("The.Office.S01E01"));
        assert!(show.matches("The.Office.US.S01E01"));
    }

    #[test]
    fn release_must_name_the_subscribed_show() {
        let show = name("Breaking Bad", None, None);
        assert!(show.matches("Breaking.Bad.S01E01"));
        for title in [
            "Not.Breaking.Bad.S01E01",
            "Breaking.Badly.S01E01",
            "Breaking.Bad.1080p",
        ] {
            assert!(!show.matches(title), "{title}");
        }
    }

    #[test]
    fn titles_are_normalised_before_matching() {
        let grey = name("Grey's Anatomy", None, None);
        assert!(grey.matches("Greys.Anatomy.S01E01"));
        assert!(grey.matches("GREYS ANATOMY s01e01"));
        assert!(name("Grey’s Anatomy", None, None).matches("Greys.Anatomy.S01E01"));
        assert!(name("Law & Order", None, None).matches("Law.and.Order.S01E01"));
        assert_eq!(normalise("Law & Order"), ["law", "and", "order"]);
    }

    #[test]
    fn release_of_another_show_is_never_chosen() {
        let us = name("The Office", Some("2005-03-24"), Some("us"));
        let rs = [release("The.Office.UK.S01E02.1080p", 1, 9)];
        assert_eq!(pick_for(&us, &ReleaseRules::default(), &rs), None);
    }

    fn one_piece_1180(title: &str) -> bool {
        name("One Piece", Some("1999-10-20"), Some("JP")).matches_number(
            title,
            SeasonNumber::new(23),
            EpisodeNumber::new(1180),
        )
    }

    #[test]
    fn numbers_that_run_on_accept_the_number_bare_or_under_season_one_or_its_own() {
        for title in [
            "One Piece 1180 1080p",
            "One Piece - 1180 [1080p]",
            "One Piece 1180 (1920x1080)",
            "One Piece 1180 - 1080p",
            "One Piece - 1180 - 10bit 1080p",
            "One Piece S01E1180 1080p",
            "One Piece S23E1180 1080p",
            "One Piece 1999 1180",
            "One Piece JP S01E1180",
            "[Group] One Piece 1180 1080p",
            "One Piece S01E1180 1080p WEB-DL AAC2.0 H.264",
            "[Group] One Piece - 1180 (1080p) [ABCD1234].mkv",
            "One Piece 1180 1080p WEB x264 AAC 5.1",
            "One Piece 1180 v2 1080p",
            "One Piece 1180 S23 1080p",
            "One Piece 1180 ワンピース 1080p",
            "One Piece 1180 Episode Title 1080p",
        ] {
            assert!(one_piece_1180(title), "{title}");
        }
    }

    #[test]
    fn release_of_several_episodes_is_refused() {
        for title in [
            "One Piece 1156-1180",
            "One Piece 1180-1181",
            "One Piece 1180 ~ 1190",
            "One Piece S01E1180-E1181",
            "One Piece S01E1180-1181",
            "One Piece S01E1180-S01E1181",
            "One Piece S01E1180E1181",
            "One Piece 1180 & 1181",
            "One Piece 1180+1181",
            "One Piece 1180 to 1190",
            "One Piece 1180 through 1190 1080p",
            "One Piece 1180 thru 1190 1080p",
            "One Piece 1180-1181v2",
            "One Piece 1180-EP1181",
            "One Piece 1180–1181",
            "One Piece 1180～1190",
            "One Piece 1180.5",
            "[Group] One Piece 1180-1181",
            "One Piece S01E1180-E1181E1182 1080p",
            "One Piece 1180-1181END 1080p",
            "One Piece 1180-Ep.1181",
            "One Piece 1180 - Episode 1181",
            "One Piece 1180 и 1181 1080p",
            "One Piece 1180 〜 第1181話 1080p",
            "One Piece 1180-Episode1181 1080p",
            "One Piece 1180-Eps1181 1080p",
            "One Piece 1180 Episodes 1181 1080p",
            "One Piece 1180 - E 1181 1080p",
        ] {
            assert!(!one_piece_1180(title), "{title}");
        }
    }

    #[test]
    fn release_of_another_number_season_or_title_is_refused() {
        for title in [
            "One Piece Movie 01 - S01E1180",
            "One Piece 1179",
            "One Piece S01E1179",
            "One Piece S22E1180",
            "Two Piece 1180",
            "[A][B] One Piece 1180",
            "One Piece 劇場版 1180 1080p",
        ] {
            assert!(!one_piece_1180(title), "{title}");
        }
    }

    #[test]
    fn ambiguous_show_titles_never_match_a_bare_number() {
        for (show, title, wanted, expected) in [
            ("Stub 24", "Stub 24 1180", 1180, true),
            ("Stub", "Stub 24 1180", 24, false),
            ("One Piece", "One Piece 1999 1080p", 1999, false),
            ("One Piece", "One Piece S01E1999", 1999, true),
            ("ワンピース", "1180 1080p", 1180, false),
            ("[Oshi no Ko]", "[Oshi no Ko] 1180", 1180, true),
            ("One Piece", "One Piece 1999-2000 1080p", 2000, false),
            ("One Piece", "One Piece 1999 S01E2000", 2000, true),
            ("ワンピース", "ワンピース 1180 1080p", 1180, true),
            ("Pokémon", "POKÉMON 1180 1080p", 1180, true),
            ("…", "1180 1080p", 1180, false),
        ] {
            let matched = name(show, Some("1999-10-20"), None).matches_number(
                title,
                SeasonNumber::new(1),
                EpisodeNumber::new(wanted),
            );
            assert_eq!(matched, expected, "{show}: {title} for {wanted}");
        }
    }

    #[test]
    fn preferred_resolution_beats_more_seeders_at_fallback() {
        let rs = [
            release("Show S01E02 720p", 1, 500),
            release("Show S01E02 1080p", 1, 5),
        ];
        assert_eq!(
            pick(&ReleaseRules::default(), &rs),
            Some("Show S01E02 1080p")
        );
    }

    #[test]
    fn fallback_is_used_only_without_a_preferred_release() {
        let rs = [
            release("Show S01E02 2160p", 1, 900),
            release("Show S01E02 720p", 1, 1),
        ];
        assert_eq!(
            pick(&ReleaseRules::default(), &rs),
            Some("Show S01E02 720p")
        );
    }

    #[test]
    fn release_above_max_size_is_never_chosen() {
        let rules = ReleaseRules {
            max_size: 100,
            ..ReleaseRules::default()
        };
        let rs = [
            release("Show S01E02 1080p", 101, 50),
            release("Show S01E02 720p", 100, 1),
        ];
        assert_eq!(pick(&rules, &rs), Some("Show S01E02 720p"));
        assert_eq!(pick(&rules, &rs[..1]), None);
    }

    #[test]
    fn release_of_exactly_max_size_is_allowed() {
        let rules = ReleaseRules {
            max_size: 100,
            ..ReleaseRules::default()
        };
        let rs = [release("Show S01E02 1080p", 100, 1)];
        assert_eq!(pick(&rules, &rs), Some("Show S01E02 1080p"));
    }

    #[test]
    fn most_seeders_wins_and_ties_keep_the_first() {
        let rs = [
            release("Show S01E02 1080p A", 1, 7),
            release("Show S01E02 1080p B", 1, 9),
            release("Show S01E02 1080p C", 1, 9),
        ];
        assert_eq!(
            pick(&ReleaseRules::default(), &rs),
            Some("Show S01E02 1080p B")
        );
    }

    #[test]
    fn other_or_unknown_resolutions_are_never_chosen() {
        let rs = [
            release("Show S01E02 2160p", 1, 1),
            release("Show S01E02 480p", 1, 1),
            release("Show S01E02", 1, 1),
        ];
        assert_eq!(pick(&ReleaseRules::default(), &rs), None);
    }

    #[test]
    fn release_for_another_episode_is_ignored() {
        for title in [
            "Show S01E20 1080p",
            "Show S10E02 1080p",
            "Show S01 1080p",
            "Show 1080p",
        ] {
            assert_eq!(
                pick(&ReleaseRules::default(), &[release(title, 1, 1)]),
                None
            );
        }
        for title in ["Show S01E02 1080p", "Show s1e2 1080p", "Show.S1E02.1080p"] {
            assert_eq!(
                pick(&ReleaseRules::default(), &[release(title, 1, 1)]),
                Some(title)
            );
        }
    }

    #[test]
    fn resolution_is_read_from_title_tokens() {
        assert_eq!(
            Resolution::in_title("Show.S01E02.1080p.WEB-DL"),
            Resolution::parse("1080p")
        );
        assert_eq!(
            Resolution::in_title("Show S01E02 720P"),
            Resolution::parse("720p")
        );
        assert_eq!(Resolution::in_title("Show S01E02 x264"), None);
        assert_eq!(Resolution::in_title("Show S01E02 10800p"), None);
        assert_eq!(Resolution::in_title("Show S01E02 a1080p"), None);
        assert_eq!(
            Resolution::parse("1080p").map(|r| r.to_string()).as_deref(),
            Some("1080p")
        );
        assert_eq!(Resolution::parse("1080"), None);
    }

    #[test]
    fn info_hash_is_40_hex_and_lowercase() {
        let upper = HASH.to_ascii_uppercase();
        assert_eq!(
            InfoHash::parse(&upper).as_ref().map(InfoHash::as_str),
            Some(HASH)
        );
        assert_eq!(InfoHash::parse(&HASH[..39]), None);
        assert_eq!(InfoHash::parse(&format!("{HASH}0")), None);
        assert_eq!(InfoHash::parse(&format!("{}g", &HASH[..39])), None);
    }

    #[test]
    fn download_link_debug_hides_the_url() {
        let link = DownloadLink::new("http://prowlarr/dl?apikey=SECRET");
        assert!(!format!("{link:?}").contains("SECRET"));
        let r = release("Show S01E02 1080p", 1, 1);
        let r = Release {
            link: link.clone(),
            ..r
        };
        assert!(!format!("{r:?}").contains("SECRET"));
    }

    #[test]
    fn torrent_source_debug_hides_the_link_and_the_bytes() {
        let magnet = TorrentSource::Magnet(DownloadLink::new("magnet:?tr=http://t/?key=SECRET"));
        let file = TorrentSource::File(b"xxSECRETx".to_vec());
        assert_eq!(format!("{file:?}"), "File(9 bytes)");
        for source in [magnet, file] {
            let torrent = Torrent {
                hash: InfoHash::parse(HASH).expect("hash"),
                source: source.clone(),
            };
            assert!(!format!("{source:?}").contains("SECRET"));
            assert!(!format!("{torrent:?}").contains("SECRET"));
        }
    }

    #[test]
    fn default_rules_are_1080p_then_720p_under_2_gib() {
        let rules = ReleaseRules::default();
        assert_eq!(Some(rules.preferred), Resolution::parse("1080p"));
        assert_eq!(Some(rules.fallback), Resolution::parse("720p"));
        assert_eq!(rules.max_size, 2_147_483_648);
    }

    fn album(artist: &str, title: &str) -> AlbumName {
        AlbumName::new(artist, title).expect("matchable")
    }

    fn pick_album(rules: AlbumRules, releases: &[Release]) -> Option<&str> {
        rules
            .rank(&album("Radiohead", "OK Computer"), releases)
            .first()
            .map(|r| r.title.as_str())
    }

    #[test]
    fn default_album_rules_are_flac_then_mp3_320() {
        assert_eq!(
            AlbumRules::default(),
            AlbumRules {
                preferred: AudioFormat::Flac,
                fallback: AudioFormat::Mp3At320,
            }
        );
    }

    #[test]
    fn audio_format_parses_flac_and_mp3_320_ignoring_case() {
        for (s, format) in [
            ("flac", AudioFormat::Flac),
            ("FLAC", AudioFormat::Flac),
            ("mp3-320", AudioFormat::Mp3At320),
            ("MP3-320", AudioFormat::Mp3At320),
        ] {
            assert_eq!(AudioFormat::parse(s), Some(format), "{s}");
        }
        for s in ["mp3", "320", "mp3_320", " flac", "", "lossless"] {
            assert_eq!(AudioFormat::parse(s), None, "{s:?}");
        }
    }

    #[test]
    fn audio_format_is_read_from_title_tokens() {
        for (title, format) in [
            ("A - B [FLAC]", Some(AudioFormat::Flac)),
            ("A-B-WEB-FLAC-2020-GRP", Some(AudioFormat::Flac)),
            ("A - B FLAC + MP3 320", Some(AudioFormat::Flac)),
            ("A - B (2020) MP3 320", Some(AudioFormat::Mp3At320)),
            ("A - B MP3@320kbps", Some(AudioFormat::Mp3At320)),
            ("A - B 320K MP3", Some(AudioFormat::Mp3At320)),
            ("A - B MP3 V0", None),
            ("A - B 320", None),
            ("A - B MP3", None),
            ("A - Flacid", None),
            ("A - B mp3320", None),
        ] {
            assert_eq!(AudioFormat::in_title(title), format, "{title}");
        }
    }

    #[test]
    fn album_release_starts_with_the_artist_then_the_title() {
        let name = album("Radiohead", "OK Computer");
        for title in [
            "Radiohead - OK Computer (1997) [FLAC]",
            "Radiohead-OK_Computer-CD-FLAC-1997-GRP",
            "RADIOHEAD ok computer flac",
        ] {
            assert!(name.matches(title), "{title}");
        }
        for title in [
            "OK Computer - Radiohead FLAC",
            "Radiohead - Kid A FLAC",
            "Radiohead Tribute - OK Computer FLAC",
            "Not Radiohead - OK Computer FLAC",
            "Radiohead - OK FLAC",
        ] {
            assert!(!name.matches(title), "{title}");
        }
    }

    #[test]
    fn album_names_are_normalised_like_other_titles() {
        assert!(
            album("Simon & Garfunkel", "Bookends").matches("Simon.and.Garfunkel-Bookends-FLAC")
        );
        assert!(
            album("Guns N' Roses", "Appetite for Destruction")
                .matches("Guns N Roses - Appetite For Destruction MP3 320")
        );
    }

    #[test]
    fn album_name_needs_a_matchable_artist_and_title() {
        assert_eq!(AlbumName::new("…", "X"), None);
        assert_eq!(AlbumName::new("X", "…"), None);
        assert!(AlbumName::new("X", "Y").is_some());
    }

    #[test]
    fn preferred_format_beats_more_seeders_in_fallback() {
        let rs = [
            release("Radiohead - OK Computer MP3 320", 1, 500),
            release("Radiohead - OK Computer FLAC", 1, 5),
        ];
        assert_eq!(
            pick_album(AlbumRules::default(), &rs),
            Some("Radiohead - OK Computer FLAC")
        );
    }

    #[test]
    fn fallback_format_is_used_only_without_a_preferred_release() {
        let rs = [
            release("Radiohead - OK Computer MP3 320", 1, 1),
            release("Radiohead - OK Computer MP3 V0", 1, 900),
        ];
        assert_eq!(
            pick_album(AlbumRules::default(), &rs),
            Some("Radiohead - OK Computer MP3 320")
        );
        assert_eq!(pick_album(AlbumRules::default(), &[]), None);
    }

    #[test]
    fn most_seeders_wins_and_ties_keep_the_first_album_release() {
        let rs = [
            release("Radiohead - OK Computer FLAC A", 1, 7),
            release("Radiohead - OK Computer FLAC B", 1, 9),
            release("Radiohead - OK Computer FLAC C", 1, 9),
        ];
        assert_eq!(
            pick_album(AlbumRules::default(), &rs),
            Some("Radiohead - OK Computer FLAC B")
        );
    }

    #[test]
    fn release_of_another_album_is_never_chosen() {
        let rs = [
            release("Radiohead - Kid A FLAC", 1, 99),
            release("Portishead - OK Computer FLAC", 1, 99),
        ];
        assert_eq!(pick_album(AlbumRules::default(), &rs), None);
    }

    #[test]
    fn album_rules_follow_the_configured_formats() {
        let rules = AlbumRules {
            preferred: AudioFormat::Mp3At320,
            fallback: AudioFormat::Flac,
        };
        let rs = [
            release("Radiohead - OK Computer FLAC", 1, 9),
            release("Radiohead - OK Computer MP3 320", 1, 1),
        ];
        assert_eq!(
            pick_album(rules, &rs),
            Some("Radiohead - OK Computer MP3 320")
        );
    }

    #[test]
    fn releases_rank_by_resolution_then_seeders_then_listing_order() {
        let listing = |prefix: &str, rows: [(&str, u32); 6]| {
            rows.map(|(suffix, seeders)| release(&format!("{prefix} {suffix}"), 1, seeders))
        };
        let video = [
            ("720p A", 900),
            ("1080p B", 5),
            ("2160p X", 999),
            ("1080p C", 9),
            ("1080p D", 9),
            ("720p E", 1),
        ];
        let audio = [
            ("MP3 320 A", 900),
            ("FLAC B", 5),
            ("MP3 V0 X", 999),
            ("FLAC C", 9),
            ("FLAC D", 9),
            ("MP3 320 E", 1),
        ];
        let episodes = listing("Show S01E02", video);
        let movies = listing("Dune 2021", video);
        let albums = listing("Radiohead - OK Computer", audio);
        let show = name("Show", None, None);
        let dune = MovieName::new(&movie("Dune", Some("2021-10-22"), None)).expect("year");
        let rules = ReleaseRules::default();
        for (kind, ranked) in [
            (
                "episode",
                rules.rank(
                    &show,
                    SeasonNumber::new(1),
                    EpisodeNumber::new(2),
                    &episodes,
                ),
            ),
            ("movie", rules.rank_movie(&dune, &movies)),
            (
                "album",
                AlbumRules::default().rank(&album("Radiohead", "OK Computer"), &albums),
            ),
        ] {
            let order: Vec<_> = ranked
                .iter()
                .filter_map(|r| r.title.split(' ').next_back())
                .collect();
            assert_eq!(order, ["C", "D", "B", "A", "E"], "{kind}");
        }
    }
}
