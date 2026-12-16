//! Shows, their Episodes and the dates that decide what is wanted.

use std::fmt;
use std::num::NonZeroU32;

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

/// What a search lists and a Subscription shows for a Show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowSummary {
    pub id: TmdbId,
    pub title: String,
    pub first_air_date: Option<AirDate>,
    pub poster_url: Option<String>,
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

#[cfg(test)]
mod tests {
    use super::*;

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
