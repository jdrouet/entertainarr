//! Reading a Show and its Episodes from the names of a TV Library folder and its files.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use crate::{EpisodeNumber, Error, SeasonNumber, TvdbId};

/// The longest range written without an `E`, where the number may be a resolution instead.
const BARE_RANGE_MAX: u16 = 50;

/// The title and year of a folder named like `The Wire (2002)`.
#[must_use]
pub fn folder_title(name: &str) -> Option<(String, u16)> {
    let name = name.trim_end_matches(|c: char| !c.is_alphanumeric());
    let (at, _) = name.char_indices().rev().nth(3)?;
    let (rest, year) = name.split_at(at);
    let year = year
        .parse()
        .ok()
        .filter(|year| (1900..=2099).contains(year))?;
    if rest.chars().next_back().is_none_or(char::is_alphanumeric) {
        return None;
    }
    let title = rest.replace('_', " ");
    let title = title.trim_end_matches(|c: char| !c.is_alphanumeric());
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    (!title.is_empty()).then_some((title, year))
}

/// Whether two titles differ only in case, punctuation and spacing.
#[must_use]
pub fn same_title(a: &str, b: &str) -> bool {
    let key = |title: &str| -> String {
        title
            .chars()
            .flat_map(char::to_lowercase)
            .filter(|c| c.is_alphanumeric())
            .collect()
    };
    let a = key(a);
    !a.is_empty() && a == key(b)
}

/// The Episodes a file name numbers, all of one season.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEpisodes {
    pub season: SeasonNumber,
    spans: Vec<(EpisodeNumber, EpisodeNumber)>,
}

impl FileEpisodes {
    /// Inclusive bounds, ascending and disjoint: `S01E05-E12` is one pair, never eight numbers.
    #[must_use]
    pub fn spans(&self) -> &[(EpisodeNumber, EpisodeNumber)] {
        &self.spans
    }
}

/// The first `SxxEyy` numbering in a file's stem, `None` if it has no usable one.
#[must_use]
pub fn file_episodes(stem: &str) -> Option<FileEpisodes> {
    let mut previous = None;
    for (at, c) in stem.char_indices() {
        if previous.replace(c).is_some_and(char::is_alphanumeric) {
            continue;
        }
        let Some((Some(season), rest)) = stem.get(at..).and_then(|text| tagged(text, 'S')) else {
            continue;
        };
        let Some((Some(first), mut rest)) = tagged(rest, 'E') else {
            continue;
        };
        let mut spans = vec![(first, first)];
        let mut last = first;
        while let Some((number, next, is_range)) = continuation(rest, season, last) {
            let number = number?;
            if number < last {
                return None;
            }
            if number > last {
                match spans.last_mut() {
                    Some(span) if is_range => span.1 = number,
                    _ => spans.push((number, number)),
                }
            }
            (last, rest) = (number, next);
        }
        if !rest.starts_with(char::is_alphanumeric) {
            return Some(FileEpisodes {
                season: SeasonNumber::new(season),
                spans: spans
                    .into_iter()
                    .map(|(from, to)| (EpisodeNumber::new(from), EpisodeNumber::new(to)))
                    .collect(),
            });
        }
    }
    None
}

/// The next number, the text after it, and whether it ends a range starting at `last`.
/// A `None` number means the file has no usable one.
fn continuation(text: &str, season: u16, last: u16) -> Option<(Option<u16>, &str, bool)> {
    if let Some((number, rest)) = tagged(text, 'E') {
        return Some((number, rest, false));
    }
    let text = text.strip_prefix('-')?;
    if let Some((number, rest)) = tagged(text, 'E') {
        return Some((number, rest, true));
    }
    if let Some((other, rest)) = tagged(text, 'S')
        && let Some((number, rest)) = tagged(rest, 'E')
    {
        return Some((number.filter(|_| other == Some(season)), rest, true));
    }
    let (digits, rest) = digits(text)?;
    let number: u16 = digits.parse().ok()?;
    ((2..=3).contains(&digits.len())
        && !rest.starts_with(char::is_alphanumeric)
        && number > last
        && number - last <= BARE_RANGE_MAX)
        .then_some((Some(number), rest, true))
}

/// `letter` in either case then digits; the number is `None` if it does not fit.
fn tagged(text: &str, letter: char) -> Option<(Option<u16>, &str)> {
    let text = text.strip_prefix([letter, letter.to_ascii_lowercase()])?;
    let (digits, rest) = digits(text)?;
    Some((digits.parse().ok(), rest))
}

/// Splits off the leading ASCII digits, if there are any.
fn digits(text: &str) -> Option<(&str, &str)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    (end > 0).then(|| text.split_at(end))
}

/// Why a Library scan, or the confirmation of one Show folder, was refused. No text names a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ScanRefusal {
    #[error("the TV Library folder is missing")]
    LibraryMissing,
    #[error("the TV Library folder has no Show folder")]
    LibraryEmpty,
    #[error("the TV Library folder cannot be read")]
    LibraryUnreadable,
    #[error("the Show folder is missing")]
    FolderMissing,
    #[error("the Show folder cannot be read")]
    FolderUnreadable,
    #[error("the Show folder has fewer files than at the scan")]
    FewerFiles,
    #[error("the Show folder now matches another Show")]
    MatchChanged,
    #[error("the Show is no longer subscribed to")]
    NotSubscribed,
}

/// What one Show folder holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowFolder {
    /// Relative to the folder, in no set order.
    pub files: Vec<PathBuf>,
    /// The id the folder's `tvshow.nfo` gives, if it can be read.
    pub tvdb_id: Option<TvdbId>,
}

/// Port that reads the Show folders of the TV Library folder, changing nothing.
pub trait ShowFolders: Send + Sync + 'static {
    /// The names of the Show folders, in no set order.
    ///
    /// # Errors
    /// Returns [`Error::ScanRefused`] if the TV Library folder is missing or cannot be read.
    fn names(&self) -> impl Future<Output = Result<Vec<OsString>, Error>> + Send;
    /// All the files of one Show folder, never a partial list.
    ///
    /// # Errors
    /// Returns [`Error::ScanRefused`] if the TV Library folder or the Show folder is missing or
    /// cannot be read.
    fn read(&self, name: &OsStr) -> impl Future<Output = Result<ShowFolder, Error>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_name_gives_its_title_and_year() {
        for (folder, expected) in [
            ("fallout_2024", Some(("fallout", 2024))),
            ("The Wire (2002)", Some(("The Wire", 2002))),
            ("space_1999_1975", Some(("space 1999", 1975))),
            ("1923_2022", Some(("1923", 2022))),
            (".hack_sign_2002", Some((".hack sign", 2002))),
            ("What If...? (2021)", Some(("What If", 2021))),
            ("1923", None),
            ("The Wire", None),
            ("show2024", None),
            ("show_2124", None),
            ("show_1899", None),
            ("The  Wire (2002)", Some(("The Wire", 2002))),
            ("(2024)", None),
            ("The Wire (2002) [1080p]", None),
            ("進撃の巨人 (2013)", Some(("進撃の巨人", 2013))),
            ("é", None),
            ("東京2024", None),
        ] {
            let expected = expected.map(|(title, year)| (title.to_owned(), year));
            assert_eq!(folder_title(folder), expected, "{folder}");
        }
    }

    #[test]
    fn titles_match_apart_from_case_punctuation_and_spacing() {
        for (a, b, expected) in [
            ("fallout", "Fallout", true),
            ("mr robot", "Mr. Robot", true),
            ("swat", "S.W.A.T.", true),
            ("marvels agents", "Marvel's Agents", true),
            ("law order", "Law & Order", true),
            ("law and order", "Law & Order", false),
            ("POKÉMON", "Pokémon", true),
            ("pokemon", "Pokémon", false),
            ("進撃の巨人", "東京", false),
            ("!!!", "???", false),
            ("進撃の巨人 2", "東京 2", false),
            ("é", "É", true),
        ] {
            assert_eq!(same_title(a, b), expected, "{a} / {b}");
        }
    }

    /// The season and the bounds, as plain numbers.
    type Numbers = (u16, &'static [(u16, u16)]);

    #[test]
    fn a_file_name_gives_its_season_and_episodes() {
        let cases: [(&str, Option<Numbers>); 46] = [
            ("Fallout 2024 - S01E01 - The End", Some((1, &[(1, 1)]))),
            ("S08E06-E07", Some((8, &[(6, 7)]))),
            ("s08e06-e07", Some((8, &[(6, 7)]))),
            ("S01E05-E12", Some((1, &[(5, 12)]))),
            ("S01E01-E75", Some((1, &[(1, 75)]))),
            ("S01E01-E65535", Some((1, &[(1, 65535)]))),
            ("S01E01E02", Some((1, &[(1, 1), (2, 2)]))),
            ("S01E01-02", Some((1, &[(1, 2)]))),
            ("S01E01-S01E02", Some((1, &[(1, 2)]))),
            ("S01E01E05", Some((1, &[(1, 1), (5, 5)]))),
            ("S01E01-1080p", Some((1, &[(1, 1)]))),
            ("S01E01-720", Some((1, &[(1, 1)]))),
            ("S01E01-2024", Some((1, &[(1, 1)]))),
            ("S01E05-03", Some((1, &[(5, 5)]))),
            ("S01E07-E05", None),
            ("S01E02E01", None),
            ("S01E10-S02E01", None),
            ("S01E99999", None),
            ("Show 24 - S01E01 - Remake of S02E03", Some((1, &[(1, 1)]))),
            ("Fallout 2024", None),
            ("101", None),
            ("1x01", None),
            ("xS01E01", None),
            ("S01E01v2", None),
            ("S01", None),
            ("S01E01E99999", None),
            ("S01E01-E65536", None),
            ("S01E01-51", Some((1, &[(1, 51)]))),
            ("S01E01-52", Some((1, &[(1, 1)]))),
            ("S01E01-E01", Some((1, &[(1, 1)]))),
            ("S01E01-S02E05", None),
            ("S01E01E05E03", None),
            ("S01E01E03-E05", Some((1, &[(1, 1), (3, 5)]))),
            ("S01E01-10bit", Some((1, &[(1, 1)]))),
            ("S01E01-2", Some((1, &[(1, 1)]))),
            ("S01E99-101", Some((1, &[(99, 101)]))),
            ("S01E980-1000", Some((1, &[(980, 980)]))),
            ("S99999E01 S02E03", Some((2, &[(3, 3)]))),
            ("S01E99999 S02E03", Some((2, &[(3, 3)]))),
            ("S01E01v2 S02E03", Some((2, &[(3, 3)]))),
            ("S01E01 - Extra", Some((1, &[(1, 1)]))),
            ("S01E01-Extra", Some((1, &[(1, 1)]))),
            ("進撃の巨人 - S01E02", Some((1, &[(2, 2)]))),
            ("東京S01E01", None),
            ("é", None),
            ("S01E01é", None),
        ];
        for (stem, expected) in cases {
            let found = file_episodes(stem).map(|found| {
                let spans = found.spans().iter();
                let spans: Vec<_> = spans.map(|(from, to)| (from.get(), to.get())).collect();
                (found.season.get(), spans)
            });
            let expected = expected.map(|(season, spans)| (season, spans.to_vec()));
            assert_eq!(found, expected, "{stem}");
        }
    }
}
