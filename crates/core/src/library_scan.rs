//! The Library scan: matching TV Library folders to Shows, and reading Episodes from file names.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

use crate::imports::{VIDEO_EXTENSIONS, is_sample, known_extension};
use crate::shows::show_by_tvdb;
use crate::{
    AirDate, EpisodeNumber, Error, Metadata, Principal, Resolution, SeasonNumber, Show,
    ShowSummary, ShowsByYear, TmdbId, TvdbId, TvdbLookup, WantedEpisodes, library_file,
};

/// The longest range written without an `E`, where the number may be a resolution instead.
const BARE_RANGE_MAX: u16 = 50;

/// How many of a file's numbers that the Show lacks are listed one by one.
const MISSING_LISTED_MAX: usize = 20;

/// Words no title holds, besides resolutions: whatever follows one is release text.
const SURE_WORDS: &str = "1080i x264 x265 h264 h265 hevc avc xvid divx";

/// Other words of a file name that are never part of an Episode's title.
const STRONG_WORDS: &str = "4k uhd av1 webrip webdl bluray bdrip brrip dvdrip hdtv hdrip remux \
    hdr10 10bit aac ac3 eac3 ddp dts truefrench vostfr vff amzn dsnp hmax atvp atmos";

/// Quality words that a title can hold too, as it can hold a year.
const WEAK_WORDS: &str = "web blu dvd hdr proper repack internal multi french nf";

/// The rest of `WEB-DL`, `Blu-ray` and `H.264`: not title words, but no title ends before them.
const PART_WORDS: &str = "dl ray h";

/// The title and year of a folder named like `The Wire (2002)`.
#[must_use]
fn folder_title(name: &str) -> Option<(String, u16)> {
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

/// A title without its case, punctuation and spacing.
fn title_key(title: &str) -> String {
    title
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Whether two titles differ only in case, punctuation and spacing.
#[must_use]
fn same_title(a: &str, b: &str) -> bool {
    let a = title_key(a);
    !a.is_empty() && a == title_key(b)
}

/// The Episodes of each title key.
type Titles = BTreeMap<String, BTreeSet<(SeasonNumber, EpisodeNumber)>>;

/// Whether a title key is empty or a placeholder, which says nothing about an Episode.
fn names_nothing(key: &str) -> bool {
    let number = key.strip_prefix("episode");
    key.is_empty()
        || key == "tba"
        || number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn titles(show: &Show) -> Titles {
    let mut titles = Titles::new();
    for episode in &show.episodes {
        let key = title_key(&episode.title);
        if !names_nothing(&key) {
            let episodes = titles.entry(key).or_default();
            episodes.insert((episode.season, episode.number));
        }
    }
    titles
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Never in a title, nor is what follows.
    Sure,
    /// Never in a title.
    Strong,
    /// A quality word that a title can hold too.
    Weak,
    /// The rest of a quality word written in two.
    Part,
    /// A word only a title holds.
    Ordinary,
    Other,
}

/// A run of letters and digits of the text after a file's numbering.
struct Word {
    start: usize,
    kind: Kind,
    bracketed: bool,
    /// The name of a release group.
    group: bool,
}

fn words(tail: &str) -> Vec<Word> {
    let listed = |words: &str, word: &str| words.split_whitespace().any(|w| w == word);
    let mut words = Vec::new();
    let mut at = 0;
    for piece in tail.split_inclusive(|c: char| !c.is_alphanumeric()) {
        let start = at;
        at += piece.len();
        let word = piece.trim_end_matches(|c: char| !c.is_alphanumeric());
        if word.is_empty() {
            continue;
        }
        let mut before = tail.get(..start).unwrap_or_default().chars().rev();
        let mark = before.next();
        let bracketed = matches!(mark, Some('[' | '{'));
        let attached =
            bracketed || (mark == Some('-') && !before.next().is_some_and(char::is_whitespace));
        let lower = word.to_lowercase();
        let year = word.len() == 4 && word.parse().is_ok_and(|y: u16| (1900..=2099).contains(&y));
        let kind = if Resolution::parse(word).is_some() || listed(SURE_WORDS, &lower) {
            Kind::Sure
        } else if listed(STRONG_WORDS, &lower) {
            Kind::Strong
        } else if year || listed(WEAK_WORDS, &lower) {
            Kind::Weak
        } else if listed(PART_WORDS, &lower) {
            Kind::Part
        } else if word.chars().all(char::is_alphabetic)
            && !word.chars().skip(1).any(char::is_uppercase)
        {
            Kind::Ordinary
        } else {
            Kind::Other
        };
        let mut letters = word.chars();
        let capitalised =
            letters.next().is_some_and(char::is_uppercase) && letters.all(char::is_lowercase);
        words.push(Word {
            start,
            kind,
            bracketed,
            group: attached && !capitalised && !word.chars().all(char::is_numeric),
        });
    }
    words
}

/// Whether the title can end before the word at `at`.
fn is_cut(words: &[Word], at: usize) -> bool {
    let Some(rest) = words.get(at..) else {
        return false;
    };
    let starts = rest.first().is_some_and(|w| {
        matches!(w.kind, Kind::Sure | Kind::Strong | Kind::Weak)
            || (w.group && w.bracketed && w.kind != Kind::Part)
    });
    // What follows a sure word is not looked at.
    let sure = rest.iter().position(|w| w.kind == Kind::Sure);
    let looked = sure.and_then(|end| rest.get(..=end)).unwrap_or(rest);
    starts
        && !looked.iter().any(|w| w.kind == Kind::Ordinary && !w.group)
        && (looked
            .iter()
            .any(|w| matches!(w.kind, Kind::Sure | Kind::Strong))
            || at == 0
            || rest.last().is_some_and(|w| w.group))
}

/// The Episodes with the title in the text after a file's numbering, `None` if it holds no title.
fn titled(tail: &str, titles: &Titles) -> Option<BTreeSet<(SeasonNumber, EpisodeNumber)>> {
    let words = words(tail);
    let cuts: Vec<_> = (0..words.len())
        .filter(|&at| is_cut(&words, at))
        .filter_map(|at| words.get(at).map(|w| w.start))
        .collect();
    // The longest first, so that a title holding a quality word is found whole.
    let mut ends = std::iter::once(tail.len()).chain(cuts.iter().rev().copied());
    let found = ends.find_map(|end| titles.get(&title_key(tail.get(..end)?)));
    if let Some(episodes) = found {
        return Some(episodes.clone());
    }
    let end = cuts.first().copied().unwrap_or(tail.len());
    let mut in_title = words.iter().filter(|w| w.start < end);
    let only_group = in_title.next().is_some_and(|w| w.group) && in_title.next().is_none();
    let key = title_key(tail.get(..end)?);
    (!names_nothing(&key) && !only_group).then(BTreeSet::new)
}

/// The Episodes a file name numbers, all of one season.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileEpisodes<'a> {
    season: SeasonNumber,
    /// Inclusive bounds, ascending and disjoint: `S01E05-E12` is one pair, never eight numbers.
    spans: Vec<(EpisodeNumber, EpisodeNumber)>,
    /// The text after the numbering.
    tail: &'a str,
}

/// The first `SxxEyy` numbering in a file's stem, `None` if it has no usable one.
fn file_episodes(stem: &str) -> Option<FileEpisodes<'_>> {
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
                tail: rest,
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

/// Why a Library scan, a preview or the confirmation of one Show folder was refused. No text names
/// a path.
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
    #[error("the Show folder no longer matches this Show")]
    MatchChanged,
    #[error("the Show is no longer subscribed to")]
    NotSubscribed,
    #[error("the request does not say which suggested Episodes were shown; reload the page")]
    SuggestionsNotShown,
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

/// An Episode that is in the Library, with its file's path if one is recorded.
pub type StoredEpisode = (SeasonNumber, EpisodeNumber, Option<String>);

/// What is stored for a subscribed Show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredShow {
    pub wanted: WantedEpisodes,
    pub library: Vec<StoredEpisode>,
}

/// What saving a scanned Show did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedShow {
    /// The Episodes this save put in the Library.
    pub added: usize,
    pub wanted: WantedEpisodes,
}

/// The Subscriptions a Library scan reads and saves.
pub trait LibraryScanStore: Send + Sync + 'static {
    /// `None` if the Show is not subscribed to.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] if the store cannot be read or holds an unreadable value.
    fn stored_show(
        &self,
        id: TmdbId,
    ) -> impl Future<Output = Result<Option<StoredShow>, Error>> + Send;

    /// The subscribed Shows with a recorded Episode path that starts with `prefix`, byte for byte,
    /// each once.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] if the store cannot be read or holds an unreadable value.
    fn shows_with_files_under(
        &self,
        prefix: &str,
    ) -> impl Future<Output = Result<Vec<TmdbId>, Error>> + Send;

    /// Atomically saves the Show's Episodes and puts each file's Episode in the Library unless it is
    /// there already. `wanted` is used only when this call subscribes; `None` never subscribes and
    /// returns `Ok(None)`, with nothing changed, for a Show that is not stored.
    ///
    /// # Errors
    ///
    /// [`Error::Store`] if the store fails. Nothing is saved then.
    fn save_scanned_show(
        &self,
        show: &Show,
        files: &[(SeasonNumber, EpisodeNumber, String)],
        wanted: Option<WantedEpisodes>,
    ) -> impl Future<Output = Result<Option<SavedShow>, Error>> + Send;
}

/// Why a video is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileIssue {
    NoNumber,
    NotOnTmdb,
    /// Another file is used for these Episodes.
    Extra,
    /// Season 0.
    Special,
    /// The path cannot be stored.
    BadName,
    /// The title in the name is not that of the Episode with its number.
    OtherTitle,
}

/// A video of a Show folder that the review names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedFile {
    /// Relative to the Show folder.
    pub path: String,
    pub issue: FileIssue,
    /// Filled only for `NotOnTmdb`, `Extra` and `OtherTitle`.
    pub episodes: Vec<(SeasonNumber, EpisodeNumber)>,
    /// Missing numbers beyond the first 20, for `NotOnTmdb` only.
    pub more: usize,
}

/// A file whose title is that of exactly one Episode other than the one with its number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// Relative to the Show folder.
    pub path: String,
    pub number: (SeasonNumber, EpisodeNumber),
    /// Whether TMDB has `number`.
    pub on_tmdb: bool,
    pub suggested: (SeasonNumber, EpisodeNumber),
}

/// What the files of one Show folder give.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct FolderFiles {
    /// The Episodes to put in the Library, each with its file's full path.
    add: Vec<(SeasonNumber, EpisodeNumber, String)>,
    listed: Vec<ListedFile>,
    suggested: Vec<Suggestion>,
    /// Files left out because of a suggestion that is unanswered or not the one shown.
    undecided: usize,
}

/// What the page showed and the Admin answered about suggestions.
#[derive(Default)]
struct Review<'a> {
    /// By path in the folder. `None` in a scan or a preview, which show what they find.
    shown: Option<BTreeMap<&'a str, &'a Suggestion>>,
    /// `None` when not answered.
    accept: Option<bool>,
}

impl ListedFile {
    fn new(path: String, issue: FileIssue, episodes: Vec<(SeasonNumber, EpisodeNumber)>) -> Self {
        Self {
            path,
            issue,
            episodes,
            more: 0,
        }
    }
}

/// A video that holds Episodes of the Show.
struct Video {
    path: String,
    full: String,
    episodes: Vec<(SeasonNumber, EpisodeNumber)>,
    other_title: bool,
}

/// Chooses over all the folders of one Show together, giving one result per folder, in order.
fn choose_files(
    library: &Path,
    folders: &[(&str, &ShowFolder)],
    show: &Show,
    stored: &[StoredEpisode],
    review: &Review<'_>,
) -> Vec<FolderFiles> {
    let known: BTreeSet<_> = show.episodes.iter().map(|e| (e.season, e.number)).collect();
    let mut recorded = BTreeMap::<&str, Vec<_>>::new();
    for (season, number, path) in stored {
        if let Some(path) = path {
            let episodes = recorded.entry(path).or_default();
            episodes.push((*season, *number));
        }
    }
    let stored: BTreeMap<_, _> = stored
        .iter()
        .map(|(season, number, path)| ((*season, *number), path.as_deref()))
        .collect();
    let titles = titles(show);
    let (mut chosen, videos): (Vec<_>, Vec<_>) = folders
        .iter()
        .map(|(name, folder)| {
            read_folder(library, name, folder, &known, &titles, &recorded, review)
        })
        .unzip();

    let mut used = BTreeMap::new();
    for video in videos.iter().flatten() {
        for episode in &video.episodes {
            let path = stored.get(episode).copied().flatten();
            // The stored file first, then no sample, then no other title, then by path.
            let rank = |v: &Video| {
                let sample = is_sample(Path::new(&v.path));
                (path != Some(v.full.as_str()), sample, v.other_title)
            };
            let best = used.entry(*episode).or_insert(video);
            if (rank(video), Path::new(&video.full)) < (rank(best), Path::new(&best.full)) {
                *best = video;
            }
        }
    }

    for (files, videos) in chosen.iter_mut().zip(&videos) {
        for video in videos {
            let mut extra = Vec::new();
            for &(season, number) in &video.episodes {
                let episode = (season, number);
                if used.get(&episode).is_some_and(|v| v.full != video.full) {
                    extra.push(episode);
                } else if !stored.contains_key(&episode) {
                    files.add.push((season, number, video.full.clone()));
                }
            }
            if !extra.is_empty() {
                let listed = ListedFile::new(video.path.clone(), FileIssue::Extra, extra);
                files.listed.push(listed);
            }
        }
        files.add.sort();
        files
            .listed
            .sort_by(|a, b| (Path::new(&a.path), a.issue).cmp(&(Path::new(&b.path), b.issue)));
        files
            .suggested
            .sort_by(|a, b| Path::new(&a.path).cmp(Path::new(&b.path)));
    }
    chosen
}

fn without_specials(mut show: Show) -> Show {
    show.episodes.retain(|e| e.season.get() != 0);
    show
}

fn is_video(file: &Path) -> bool {
    known_extension(file, &VIDEO_EXTENSIONS).is_some()
}

fn video_count(folder: &ShowFolder) -> usize {
    folder.files.iter().filter(|file| is_video(file)).count()
}

/// What each file of one folder gives on its own, and the videos still to choose among.
fn read_folder(
    library: &Path,
    name: &str,
    folder: &ShowFolder,
    known: &BTreeSet<(SeasonNumber, EpisodeNumber)>,
    titles: &Titles,
    recorded: &BTreeMap<&str, Vec<(SeasonNumber, EpisodeNumber)>>,
    review: &Review<'_>,
) -> (FolderFiles, Vec<Video>) {
    let mut files = FolderFiles::default();
    let mut videos = Vec::new();
    for file in &folder.files {
        if !is_video(file) {
            continue;
        }
        let path = file.to_string_lossy().into_owned();
        let (full, numbers) = match numbered(library, name, file) {
            Ok(numbered) => numbered,
            Err(issue) => {
                files.listed.push(ListedFile::new(path, issue, Vec::new()));
                continue;
            }
        };
        let season = numbers.season;
        let spans = &numbers.spans;
        let total: usize = spans
            .iter()
            .map(|(from, to)| usize::from(to.get() - from.get()) + 1)
            .sum();
        // The number of a file that numbers one Episode only.
        let number = spans.first().filter(|_| total == 1);
        let number = number.map(|&(from, _)| (season, from));
        let records = recorded.get(full.as_str());
        // Looked at before any title, because TMDB can rename an Episode.
        if let (Some(number), Some(records)) = (number, records)
            && !records.contains(&number)
        {
            videos.push(Video {
                path,
                full,
                episodes: records.clone(),
                other_title: false,
            });
            continue;
        }
        let found = number.and_then(|_| titled(numbers.tail, titles));
        if records.is_none() {
            let suggestion = suggestion(&path, number, found.as_ref(), known);
            let same = review
                .shown
                .as_ref()
                .is_none_or(|shown| shown.get(path.as_str()).copied() == suggestion.as_ref());
            if suggestion.is_some() || !same {
                let suggested = suggestion.as_ref().map(|s| s.suggested);
                files.suggested.extend(suggestion);
                match (review.accept.filter(|_| same), suggested) {
                    (Some(true), Some(suggested)) => {
                        videos.push(Video {
                            path,
                            full,
                            episodes: vec![suggested],
                            other_title: false,
                        });
                        continue;
                    }
                    // Rejected: matched by its number, as a file without a suggestion.
                    (Some(false), _) => {}
                    _ => {
                        files.undecided += 1;
                        continue;
                    }
                }
            }
        }
        let episodes: Vec<_> = spans
            .iter()
            .flat_map(|&(from, to)| known.range((season, from)..=(season, to)))
            .copied()
            .collect();
        let missing = total - episodes.len();
        if missing > 0 {
            let first: Vec<_> = spans
                .iter()
                .flat_map(|(from, to)| from.get()..=to.get())
                .map(|number| (season, EpisodeNumber::new(number)))
                .filter(|episode| !known.contains(episode))
                .take(MISSING_LISTED_MAX)
                .collect();
            let more = missing - first.len();
            let listed = ListedFile::new(path.clone(), FileIssue::NotOnTmdb, first);
            files.listed.push(ListedFile { more, ..listed });
        }
        let other_title = match (&episodes[..], found) {
            ([episode], Some(found)) => {
                !found.contains(episode)
                    && (!found.is_empty() || titles.values().any(|of| of.contains(episode)))
            }
            _ => false,
        };
        if other_title {
            let listed = ListedFile::new(path.clone(), FileIssue::OtherTitle, episodes.clone());
            files.listed.push(listed);
        }
        videos.push(Video {
            path,
            full,
            episodes,
            other_title,
        });
    }
    (files, videos)
}

/// The suggestion of a file whose title is that of exactly one Episode other than `number`.
fn suggestion(
    path: &str,
    number: Option<(SeasonNumber, EpisodeNumber)>,
    found: Option<&BTreeSet<(SeasonNumber, EpisodeNumber)>>,
    known: &BTreeSet<(SeasonNumber, EpisodeNumber)>,
) -> Option<Suggestion> {
    let (number, found) = number.zip(found)?;
    let &suggested = found.first()?;
    (found.len() == 1 && suggested != number).then(|| Suggestion {
        path: path.to_owned(),
        number,
        on_tmdb: known.contains(&number),
        suggested,
    })
}

/// A video's full path and numbering, or why it cannot be used.
fn numbered<'a>(
    library: &Path,
    name: &str,
    file: &'a Path,
) -> Result<(String, FileEpisodes<'a>), FileIssue> {
    let full = library.join(name).join(file);
    let full = full
        .to_str()
        .and_then(|full| library_file(full, None, library))
        .ok_or(FileIssue::BadName)?;
    let numbers = file
        .file_stem()
        .and_then(OsStr::to_str)
        .and_then(file_episodes)
        .ok_or(FileIssue::NoNumber)?;
    if numbers.season == SeasonNumber::new(0) {
        return Err(FileIssue::Special);
    }
    Ok((full, numbers))
}

/// Why the Admin has to look at a Show folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToCheck {
    NoMatch,
    Unreadable,
    /// The folder name is not UTF-8.
    BadName,
}

/// What a scan found for one Show folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderOutcome {
    Matched {
        show: ShowSummary,
        /// The stored choice, `None` if the Show is not subscribed to.
        wanted: Option<WantedEpisodes>,
        /// The Episodes a save would put in the Library.
        to_add: usize,
        listed: Vec<ListedFile>,
        suggested: Vec<Suggestion>,
        /// `None` when no folder of the Show has a suggestion.
        answers: Option<Box<Answers>>,
    },
    ToCheck(ToCheck),
}

/// One folder's part of what saving all these folders of its Show would do after one answer.
/// Only the total is that of the saves: which folder gets a shared Episode depends on their order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerOutcome {
    pub to_add: usize,
    pub listed: Vec<ListedFile>,
}

/// The outcome of each answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answers {
    pub accepted: AnswerOutcome,
    pub rejected: AnswerOutcome,
}

/// One Show folder of a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedFolder {
    pub name: String,
    /// The number of videos, `None` if the folder cannot be read.
    pub files: Option<usize>,
    pub outcome: FolderOutcome,
}

/// The Admin's answer for one scanned folder.
#[derive(Debug)]
pub struct ConfirmFolder<'a> {
    pub folder: &'a str,
    /// The number of videos the scan showed.
    pub files_seen: usize,
    /// The Show the scan showed, or the one the Admin picked.
    pub show: TmdbId,
    /// The Admin picked the Show, so the folder's own match is not checked.
    pub picked: bool,
    /// `None` for a Show shown as subscribed to: it never subscribes.
    pub new_episodes_only: Option<bool>,
    /// The suggestions the page showed for the folder, `None` if the request does not say. No
    /// Episode is taken from them: a file is matched with what is found now.
    pub suggestions: Option<&'a [Suggestion]>,
    /// Applies only to a suggestion of `suggestions` that is still exactly the same; `None` when
    /// the Admin has not answered.
    pub accept_suggestions: Option<bool>,
}

/// What confirming one Show folder did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmedFolder {
    pub saved: SavedShow,
    /// Files left out because of a suggestion that is unanswered or not the one shown.
    pub undecided: usize,
}

/// The Admin's scan of the TV Library folder, one Show per folder.
#[derive(Debug)]
pub struct LibraryScan<M, S, F> {
    metadata: M,
    store: S,
    folders: F,
    library: PathBuf,
    now: fn() -> i64,
}

impl<M, S, F> LibraryScan<M, S, F>
where
    M: Metadata + TvdbLookup + ShowsByYear,
    S: LibraryScanStore,
    F: ShowFolders,
{
    /// `library` is `library.tv`, the folder `folders` reads.
    #[must_use]
    pub fn new(metadata: M, store: S, folders: F, library: PathBuf, now: fn() -> i64) -> Self {
        Self {
            metadata,
            store,
            folders,
            library,
            now,
        }
    }

    /// What saving each Show folder would add, sorted by folder name. Writes nothing.
    /// An Episode held by several folders of one Show counts once.
    ///
    /// # Errors
    /// `Forbidden` for a User, before anything is read. [`Error::ScanRefused`] if the TV Library
    /// folder is missing, empty or unreadable. A metadata or store error stops the scan.
    pub async fn scan(&self, by: &Principal) -> Result<Vec<ScannedFolder>, Error> {
        by.authorize_admin()?;
        let mut names = self.folders.names().await?;
        if names.is_empty() {
            return Err(Error::ScanRefused(ScanRefusal::LibraryEmpty));
        }
        names.sort();
        let mut rows = Vec::with_capacity(names.len());
        let mut shows = BTreeMap::new();
        for name in &names {
            match self.find(name).await? {
                Ok((name, folder, show)) => shows
                    .entry(show.summary.id)
                    .or_insert_with(|| (show, Vec::new()))
                    .1
                    .push((name, folder)),
                Err(row) => rows.push(row),
            }
        }
        for (show, folders) in shows.into_values() {
            rows.extend(self.matched(show, folders).await?);
        }
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(rows)
    }

    /// The rows a scan would give for the named folders if they were all of one Show, in the order
    /// of the request. Each folder comes with the number of videos the page showed. Writes nothing.
    ///
    /// # Errors
    /// `Forbidden` for a User, before anything is read. [`Error::FolderRefused`] if a folder is
    /// missing or unreadable or holds fewer videos than shown, [`Error::ScanRefused`] if the TV
    /// Library folder is missing or unreadable. `UnknownShow` if TMDB lacks the Show, or a metadata
    /// or store error.
    pub async fn preview(
        &self,
        by: &Principal,
        show: TmdbId,
        folders: &[(&str, usize)],
    ) -> Result<Vec<ScannedFolder>, Error> {
        by.authorize_admin()?;
        let mut read = Vec::with_capacity(folders.len());
        for &(name, files_seen) in folders {
            let folder = self.read_seen(name, files_seen).await;
            let folder = folder.map_err(|error| match error {
                Error::ScanRefused(
                    refusal @ (ScanRefusal::FolderMissing
                    | ScanRefusal::FolderUnreadable
                    | ScanRefusal::FewerFiles),
                ) => Error::FolderRefused {
                    folder: name.to_owned(),
                    refusal,
                },
                error => error,
            })?;
            read.push((name, folder));
        }
        let show = self.metadata.show(show).await?.map(without_specials);
        self.matched(show.ok_or(Error::UnknownShow)?, read).await
    }

    /// Saves the Show of one scanned folder, from the files it holds now.
    ///
    /// # Errors
    /// `Forbidden` for a User, before anything is read. [`Error::ScanRefused`] if the folder is
    /// missing or unreadable, holds fewer videos than the scan showed, no longer matches the Show
    /// the scan showed when the Show was not picked, its Show is not subscribed to and no choice
    /// is given, or it has a suggestion and the request does not say which were shown.
    /// `UnknownShow` if TMDB lacks a picked Show. `Clock` if the clock is out of range, or a
    /// metadata or store error.
    pub async fn confirm(
        &self,
        by: &Principal,
        request: &ConfirmFolder<'_>,
    ) -> Result<ConfirmedFolder, Error> {
        by.authorize_admin()?;
        let name = request.folder;
        let wanted = match request.new_episodes_only {
            Some(true) => {
                let today = AirDate::from_unix_secs((self.now)()).ok_or(Error::Clock)?;
                Some(WantedEpisodes::AiringFrom(today))
            }
            Some(false) => Some(WantedEpisodes::Everything),
            None => None,
        };
        let folder = self.read_seen(name, request.files_seen).await?;
        let show = if request.picked {
            let show = self.metadata.show(request.show).await?;
            show.map(without_specials).ok_or(Error::UnknownShow)?
        } else {
            self.match_folder(name, folder.tvdb_id)
                .await?
                .filter(|show| show.summary.id == request.show)
                .ok_or(Error::ScanRefused(ScanRefusal::MatchChanged))?
        };
        let stored = self.store.stored_show(show.summary.id).await?;
        let library = stored.as_ref().map_or(&[][..], |s| &s.library);
        let shown = request.suggestions.unwrap_or_default();
        let review = Review {
            shown: Some(shown.iter().map(|s| (s.path.as_str(), s)).collect()),
            accept: request.accept_suggestions,
        };
        let files = choose_files(&self.library, &[(name, &folder)], &show, library, &review)
            .pop()
            .unwrap_or_default();
        if request.suggestions.is_none() && !files.suggested.is_empty() {
            return Err(Error::ScanRefused(ScanRefusal::SuggestionsNotShown));
        }
        let saved = self
            .store
            .save_scanned_show(&show, &files.add, wanted)
            .await?
            .ok_or(Error::ScanRefused(ScanRefusal::NotSubscribed))?;
        Ok(ConfirmedFolder {
            saved,
            undecided: files.undecided,
        })
    }

    /// The named folder, if it holds at least the videos the page showed.
    async fn read_seen(&self, name: &str, files_seen: usize) -> Result<ShowFolder, Error> {
        // The folder port joins the name to its root as it is, so nothing else may get through.
        let part = Path::new(name).components().next();
        if part != Some(Component::Normal(OsStr::new(name))) {
            return Err(Error::ScanRefused(ScanRefusal::FolderMissing));
        }
        let folder = self.folders.read(OsStr::new(name)).await?;
        if video_count(&folder) < files_seen {
            return Err(Error::ScanRefused(ScanRefusal::FewerFiles));
        }
        Ok(folder)
    }

    /// The folder with its Show, or its row when it has none.
    async fn find<'a>(
        &self,
        name: &'a OsStr,
    ) -> Result<Result<(&'a str, ShowFolder, Show), ScannedFolder>, Error> {
        let to_check = |files, reason| ScannedFolder {
            name: name.to_string_lossy().into_owned(),
            files,
            outcome: FolderOutcome::ToCheck(reason),
        };
        let folder = match self.folders.read(name).await {
            Ok(folder) => folder,
            Err(Error::ScanRefused(ScanRefusal::FolderMissing | ScanRefusal::FolderUnreadable)) => {
                return Ok(Err(to_check(None, ToCheck::Unreadable)));
            }
            Err(error) => return Err(error),
        };
        let files = Some(video_count(&folder));
        let Some(name) = name.to_str() else {
            return Ok(Err(to_check(files, ToCheck::BadName)));
        };
        Ok(match self.match_folder(name, folder.tvdb_id).await? {
            None => Err(to_check(files, ToCheck::NoMatch)),
            Some(show) => Ok((name, folder, show)),
        })
    }

    /// The folder's Show: the one whose recorded files lie in it, else by the nfo id, else by the
    /// name's title and year.
    async fn match_folder(
        &self,
        name: &str,
        tvdb_id: Option<TvdbId>,
    ) -> Result<Option<Show>, Error> {
        let mut found = self.recorded_show(name).await?;
        if found.is_none()
            && let Some(id) = tvdb_id
        {
            found = show_by_tvdb(&self.metadata, id).await?;
        }
        if found.is_none()
            && let Some((title, year)) = folder_title(name)
        {
            let results = self.metadata.shows_by_year(&title, year).await?;
            let mut ids: BTreeSet<_> = results
                .into_iter()
                .filter(|show| same_title(&show.title, &title))
                .filter(|show| show.first_air_date.is_some_and(|date| date.year() == year))
                .map(|show| show.id)
                .collect();
            if let (Some(id), None) = (ids.pop_first(), ids.pop_first()) {
                found = self.metadata.show(id).await?;
            }
        }
        Ok(found.map(without_specials))
    }

    /// The Show of the recorded files in the folder, if they are all of one.
    async fn recorded_show(&self, name: &str) -> Result<Option<Show>, Error> {
        // The stored paths have this form; the final `/` keeps out a longer folder name.
        let folder = self.library.join(name);
        let folder = folder.to_str();
        let Some(folder) = folder.and_then(|f| library_file(f, None, &self.library)) else {
            return Ok(None);
        };
        let ids = self
            .store
            .shows_with_files_under(&format!("{folder}/"))
            .await?;
        match ids[..] {
            [id] => self.metadata.show(id).await,
            _ => Ok(None),
        }
    }

    /// The rows of all the folders of one Show.
    async fn matched(
        &self,
        show: Show,
        folders: Vec<(&str, ShowFolder)>,
    ) -> Result<Vec<ScannedFolder>, Error> {
        let stored = self.store.stored_show(show.summary.id).await?;
        let library = stored.as_ref().map_or(&[][..], |s| &s.library);
        let group: Vec<_> = folders
            .iter()
            .map(|(name, folder)| (*name, folder))
            .collect();
        let choose = |accept| {
            let review = Review {
                shown: None,
                accept,
            };
            choose_files(&self.library, &group, &show, library, &review)
        };
        let chosen = choose(None);
        // Every folder gets them: an accepted file can make a file of another folder extra.
        let mut answers = Vec::new();
        if chosen.iter().any(|files| !files.suggested.is_empty()) {
            let outcome = |files: FolderFiles| AnswerOutcome {
                to_add: files.add.len(),
                listed: files.listed,
            };
            let both = choose(Some(true)).into_iter().zip(choose(Some(false)));
            answers.extend(both.map(|(accepted, rejected)| {
                Box::new(Answers {
                    accepted: outcome(accepted),
                    rejected: outcome(rejected),
                })
            }));
        }
        let mut answers = answers.into_iter();
        let rows = folders.iter().zip(chosen);
        Ok(rows
            .map(|((name, folder), chosen)| ScannedFolder {
                name: (*name).to_owned(),
                files: Some(video_count(folder)),
                outcome: FolderOutcome::Matched {
                    show: show.summary.clone(),
                    wanted: stored.as_ref().map(|s| s.wanted),
                    to_add: chosen.add.len(),
                    listed: chosen.listed,
                    suggested: chosen.suggested,
                    answers: answers.next(),
                },
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::fakes::{FakeFolders, FakeMetadata, FakeStore, admin, alice, clock, set_clock};
    use crate::{AirDate, Episode, ShowStore, block_on};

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
                let spans = found.spans.iter();
                let spans: Vec<_> = spans.map(|(from, to)| (from.get(), to.get())).collect();
                (found.season.get(), spans)
            });
            let expected = expected.map(|(season, spans)| (season, spans.to_vec()));
            assert_eq!(found, expected, "{stem}");
        }
    }

    fn summary(id: u32, title: &str, aired: &str) -> ShowSummary {
        ShowSummary {
            id: TmdbId::new(id).expect("id"),
            title: title.to_owned(),
            first_air_date: AirDate::parse(aired),
            poster_url: None,
            origin_country: None,
        }
    }

    fn show(summary: ShowSummary, episodes: &[(u16, u16, u16)]) -> Show {
        let episodes = episodes.iter().flat_map(|&(season, first, last)| {
            (first..=last).map(move |number| Episode {
                season: SeasonNumber::new(season),
                number: EpisodeNumber::new(number),
                title: String::new(),
                air_date: None,
            })
        });
        Show {
            summary,
            episodes: episodes.collect(),
        }
    }

    /// Runs over folders of a Show that has the given `(season, first, last)` Episodes.
    fn choose<P: AsRef<Path>>(
        folders: &[(&str, &[P])],
        episodes: &[(u16, u16, u16)],
        stored: &[StoredEpisode],
    ) -> Vec<FolderFiles> {
        choose_show(folders, &show(summary(1, "Show", ""), episodes), stored)
    }

    fn choose_show<P: AsRef<Path>>(
        folders: &[(&str, &[P])],
        show: &Show,
        stored: &[StoredEpisode],
    ) -> Vec<FolderFiles> {
        let owned: Vec<_> = folders
            .iter()
            .map(|(_, files)| ShowFolder {
                files: files.iter().map(|f| f.as_ref().to_owned()).collect(),
                tvdb_id: None,
            })
            .collect();
        let folders = folders.iter().zip(&owned);
        let folders: Vec<_> = folders.map(|((name, _), folder)| (*name, folder)).collect();
        let review = Review::default();
        choose_files(Path::new("/data/tv"), &folders, show, stored, &review)
    }

    fn titled_show(episodes: &[(u16, u16, &str)]) -> Show {
        let episodes = episodes.iter().map(|&(season, number, title)| Episode {
            season: SeasonNumber::new(season),
            number: EpisodeNumber::new(number),
            title: title.to_owned(),
            air_date: None,
        });
        Show {
            summary: summary(1, "Show", ""),
            episodes: episodes.collect(),
        }
    }

    /// Season, number and the path under the TV Library folder.
    fn added(files: &FolderFiles) -> Vec<(u16, u16, &str)> {
        let add = files.add.iter();
        add.map(|(s, n, path)| (s.get(), n.get(), path.trim_start_matches("/data/tv/")))
            .collect()
    }

    fn entry(path: &str, issue: FileIssue, episodes: &[(u16, u16)]) -> ListedFile {
        let episodes = episodes.iter();
        let episodes = episodes.map(|&(s, n)| (SeasonNumber::new(s), EpisodeNumber::new(n)));
        ListedFile::new(path.to_owned(), issue, episodes.collect())
    }

    fn pilot(path: Option<String>) -> StoredEpisode {
        (SeasonNumber::new(1), EpisodeNumber::new(1), path)
    }

    fn season_one(numbers: impl IntoIterator<Item = u16>) -> Vec<(u16, u16)> {
        numbers.into_iter().map(|n| (1, n)).collect()
    }

    #[test]
    fn a_range_adds_every_episode_tmdb_knows() {
        let file = "S01E05-E12.mkv";
        let got = choose(&[("Show", &[file])], &[(1, 1, 10)], &[]);
        let expected: Vec<_> = (5..=10).map(|n| (1, n, "Show/S01E05-E12.mkv")).collect();
        assert_eq!(added(&got[0]), expected);
        let missing = entry(file, FileIssue::NotOnTmdb, &season_one([11, 12]));
        assert_eq!(got[0].listed, [missing]);

        let got = choose(&[("Show", &["S01E05-E10.mkv"])], &[(1, 1, 10)], &[]);
        assert_eq!(got[0].listed, []);
    }

    #[test]
    fn a_range_longer_than_fifty_is_added_whole() {
        let got = choose(&[("Show", &["S01E01-E75.mkv"])], &[(1, 1, 75)], &[]);
        assert_eq!(got[0].add.len(), 75);
        assert_eq!(got[0].listed, []);
    }

    #[test]
    fn a_huge_range_lists_few_missing_numbers() {
        // TMDB repeating an Episode must not change the count.
        let ten: &[_] = &[(1, 1, 10), (1, 1, 1)];
        let twenty = season_one(11..=30);
        let spanned = season_one((1..=15).chain(20..=24));
        for (file, episodes, numbers, more) in [
            ("S01E01-E65535.mkv", ten, twenty.clone(), 65505),
            ("S01E01-E30.mkv", ten, twenty.clone(), 0),
            ("S01E01-E31.mkv", ten, twenty, 1),
            ("S01E01-E15E20-E35.mkv", &[(2, 1, 1)], spanned, 11),
        ] {
            let got = choose(&[("Show", &[file])], episodes, &[]);
            let expected = entry(file, FileIssue::NotOnTmdb, &numbers);
            assert_eq!(got[0].listed, [ListedFile { more, ..expected }], "{file}");
        }
    }

    #[test]
    fn second_file_for_an_episode_is_extra() {
        let files: &[&str] = &["c S01E03-E04.mkv", "b S01E02-E03.mkv", "a S01E01-E02.mkv"];
        let got = choose(&[("Show", files)], &[(1, 1, 3)], &[]);
        assert_eq!(
            added(&got[0]),
            [
                (1, 1, "Show/a S01E01-E02.mkv"),
                (1, 2, "Show/a S01E01-E02.mkv"),
                (1, 3, "Show/b S01E02-E03.mkv"),
            ]
        );
        assert_eq!(
            got[0].listed,
            [
                entry(files[1], FileIssue::Extra, &[(1, 2)]),
                entry(files[0], FileIssue::NotOnTmdb, &[(1, 4)]),
                entry(files[0], FileIssue::Extra, &[(1, 3)]),
            ]
        );
    }

    #[test]
    fn folders_of_one_show_are_chosen_together() {
        let got = choose(
            &[
                ("Fallout (2024)", &["S01E01.mkv", "S01E02.mkv"]),
                ("Fallout", &["S01E01.mkv"]),
                ("empty", &[]),
            ],
            &[(1, 1, 2)],
            &[],
        );
        assert_eq!(added(&got[0]), [(1, 2, "Fallout (2024)/S01E02.mkv")]);
        let extra = entry("S01E01.mkv", FileIssue::Extra, &[(1, 1)]);
        assert_eq!(got[0].listed, [extra]);
        assert_eq!(added(&got[1]), [(1, 1, "Fallout/S01E01.mkv")]);
        assert_eq!(got[1].listed, []);
        assert_eq!(got[2], FolderFiles::default());
    }

    #[test]
    fn the_stored_file_is_the_used_one() {
        let files: &[&str] = &["Sample/S01E01.mkv", "a S01E01.mkv", "b S01E01.mkv"];
        for (stored, extra) in [
            (Some("b S01E01.mkv"), [files[0], files[1]]),
            (Some("Sample/S01E01.mkv"), [files[1], files[2]]),
            (Some("gone.mkv"), [files[0], files[2]]),
            (None, [files[0], files[2]]),
        ] {
            let path = stored.map(|file| format!("/data/tv/Show/{file}"));
            let got = choose(&[("Show", files)], &[(1, 1, 1)], &[pilot(path)]);
            let extra = extra.map(|file| entry(file, FileIssue::Extra, &[(1, 1)]));
            assert_eq!(got[0].listed, extra, "{stored:?}");
            assert_eq!(added(&got[0]), [], "{stored:?}");
        }
    }

    #[test]
    fn an_imported_episode_with_one_file_is_not_extra() {
        for path in [None, Some("/data/tv/Other/S01E01.mkv".to_owned())] {
            let got = choose(&[("Show", &["S01E01.mkv"])], &[(1, 1, 1)], &[pilot(path)]);
            assert_eq!(got[0].listed, []);
            assert_eq!(added(&got[0]), []);
        }
    }

    #[test]
    fn a_sample_beside_the_real_file_is_the_extra_one() {
        let files: &[&str] = &["Sample/S01E01.mkv", "Show - S01E01.mkv"];
        let got = choose(&[("Show", files)], &[(1, 1, 1)], &[]);
        assert_eq!(added(&got[0]), [(1, 1, "Show/Show - S01E01.mkv")]);
        let extra = entry(files[0], FileIssue::Extra, &[(1, 1)]);
        assert_eq!(got[0].listed, [extra]);
    }

    #[test]
    fn an_episode_titled_the_sample_is_added() {
        for file in ["Show - S01E05 - The Sample.mkv", "Sample/S01E05.mkv"] {
            let got = choose(&[("Show", &[file])], &[(1, 5, 5)], &[]);
            assert_eq!(got[0].add.len(), 1, "{file}");
            assert_eq!(got[0].listed, [], "{file}");
        }
    }

    /// Whether a file alone is added by its numbers, and flagged or not as said.
    fn gives(show: &Show, stem: &str, flagged: bool) -> bool {
        let file = format!("{stem}.mkv");
        let got = choose_show(&[("Show", &[&file])], show, &[]);
        let numbers = file_episodes(stem).expect("numbered");
        let known: Vec<_> = show
            .episodes
            .iter()
            .map(|e| (e.season, e.number))
            .filter(|&(s, n)| {
                let spans = numbers.spans.iter();
                s == numbers.season && { spans }.any(|&(from, to)| (from..=to).contains(&n))
            })
            .map(|(s, n)| (s.get(), n.get()))
            .collect();
        let path = format!("Show/{file}");
        let add: Vec<_> = known.iter().map(|&(s, n)| (s, n, path.as_str())).collect();
        let expected = flagged.then(|| entry(&file, FileIssue::OtherTitle, &known));
        let listed = got[0].listed.iter();
        let found = listed.filter(|f| f.issue == FileIssue::OtherTitle);
        found.eq(&expected) && added(&got[0]) == add
    }

    #[test]
    fn a_file_whose_title_is_not_that_of_its_number_is_flagged() {
        let show = titled_show(&[
            (1, 1, "Pilot"),
            (1, 2, "The Web"),
            (1, 3, "1969"),
            (1, 4, "Law & Order"),
            (1, 5, "Pokémon"),
            (1, 6, "Episode 6"),
            (1, 7, ""),
            (1, 8, "The Gift"),
            (1, 9, "The Gift (2)"),
            (1, 10, "!!!"),
            (1, 11, "TBA"),
            (1, 12, "The"),
            (1, 13, "Proper"),
            (1, 15, "Pilot HDTV"),
            (2, 1, "Pilot"),
        ]);
        let mut wrong = Vec::new();
        for (stem, flagged) in [
            ("Show 1999 - S01E01 - Pilot", false),
            ("Show.S01E01.Pilot.1080p", false),
            ("S01E01.Pilot.x264", false),
            ("S01E01.Pilot.BluRay", false),
            ("S01E01.Pilot.1080i", false),
            ("S01E01.1080i", false),
            ("S01E01.Pilot.1080p.BluRay.x264-Silence", false),
            ("S01E01.Pilot.1080p.WEB-DL.DDP5.1.H.264-NTb", false),
            ("s01e01.pilot.web.dl.1080p", false),
            ("S01E01 - Pilot Blu-Ray 1080p", false),
            ("S01E01.Pilot.WEB.H.264-NTb", false),
            ("S01E01 - Pilot (1080p BluRay x265 Silence)", false),
            ("S01E01.Pilot.1080p.BluRay.Dual.Audio.x265", false),
            ("S01E01.Pilot.1080p.BluRay.x264-DEMAND.rarbg", false),
            ("S02E01 - Pilot", false),
            ("S01E15 - Pilot HDTV", false),
            ("Show.S01E01.Pilot.WEB.x264-GRP", false),
            ("S01E01.Pilot.1999.1080p", false),
            ("S01E01.Pilot.WEB-GRP", false),
            ("S01E01 - Pilot [GRP]", false),
            ("S01E02 - The Web", false),
            ("S01E02.The.Web.1080p", false),
            ("S01E03 - 1969", false),
            ("S01E04 - law order", false),
            ("S01E09 - The Gift (2)", false),
            ("S01E13 - Proper", false),
            ("S01E01", false),
            ("S01E01.1080p", false),
            ("S01E01.WEB.x264-GRP", false),
            ("S01E01.FRENCH.720p", false),
            ("S01E01.REPACK", false),
            ("S01E01 - !!!", false),
            ("S01E01-LOL", false),
            ("S01E01-LOL[eztv]", false),
            ("S01E01 - Episode 1", false),
            ("S01E01 - Episode #1.5", false),
            ("S01E01 - TBA", false),
            ("S01E06 - Anything", false),
            ("S01E07 - Anything", false),
            ("S01E10 - Anything", false),
            ("S01E11 - Anything", false),
            ("S01E01-E02 - Anything", false),
            ("S01E13-E14 - Pilot", false),
            ("S01E01 - Something Else", true),
            ("S01E01 - Pilot [dl]", true),
            ("S01E12 - The BluRay Revolution", true),
            ("S01E01.Something.Else.1080p", true),
            ("S01E02 - Pilot", true),
            ("S01E02-Pilot", true),
            ("S01E01-Extra", true),
            ("S01E01-Something Else", true),
            ("S01E01 - The Web of Lies", true),
            ("S01E12 - The Web of Lies", true),
            ("S01E08 - The Gift [3]", true),
            ("S01E08 - The Gift (3)", true),
            ("S01E01 - Pilot 1969", true),
            ("S01E12 - The 4K Revolution", true),
            ("S01E12 - The French Web of Lies", true),
            ("S01E08 - The Gift [Final]", true),
            ("S01E01 - Web of Lies", true),
            ("S01E01 - French Connection", true),
            ("S01E01 - 1999 Problems", true),
            ("S01E01 - French Web of Lies", true),
            ("S01E04 - Law and Order", true),
            ("S01E05 - Pokemon", true),
            ("S01E07 - Pilot", true),
            ("S01E06 - Pilot", true),
        ] {
            if !gives(&show, stem, flagged) {
                wrong.push(stem);
            }
        }
        assert_eq!(wrong, [""; 0]);
    }

    #[test]
    fn a_file_without_its_number_on_tmdb_is_not_flagged() {
        let show = titled_show(&[(1, 1, "Pilot")]);
        let file = "S02E09 - Nothing.mkv";
        let got = choose_show(&[("Show", &[file])], &show, &[]);
        let missing = entry(file, FileIssue::NotOnTmdb, &[(2, 9)]);
        assert_eq!(got[0].listed, [missing]);
        assert_eq!(added(&got[0]), []);
    }

    #[test]
    fn the_file_with_the_right_title_is_used() {
        let show = titled_show(&[(1, 1, "Pilot")]);
        let files: &[&str] = &["a S01E01 - Nothing.mkv", "b S01E01 - Pilot.mkv"];
        let got = choose_show(&[("Show", files)], &show, &[]);
        assert_eq!(added(&got[0]), [(1, 1, "Show/b S01E01 - Pilot.mkv")]);
        assert_eq!(
            got[0].listed,
            [
                entry(files[0], FileIssue::Extra, &[(1, 1)]),
                entry(files[0], FileIssue::OtherTitle, &[(1, 1)]),
            ]
        );
    }

    #[test]
    fn a_flagged_file_wins_over_a_sample() {
        let show = titled_show(&[(1, 1, "Pilot")]);
        let files: &[&str] = &["Sample/S01E01 - Pilot.mkv", "S01E01 - Nothing.mkv"];
        let got = choose_show(&[("Show", files)], &show, &[]);
        assert_eq!(added(&got[0]), [(1, 1, "Show/S01E01 - Nothing.mkv")]);
    }

    #[test]
    fn a_recorded_file_is_used_even_when_flagged() {
        let show = titled_show(&[(1, 1, "Pilot")]);
        let files: &[&str] = &["a S01E01 - Nothing.mkv", "b S01E01 - Pilot.mkv"];
        let recorded = pilot(Some(format!("/data/tv/Show/{}", files[0])));
        let got = choose_show(&[("Show", files)], &show, &[recorded]);
        assert_eq!(added(&got[0]), []);
        assert_eq!(
            got[0].listed,
            [
                entry(files[0], FileIssue::OtherTitle, &[(1, 1)]),
                entry(files[1], FileIssue::Extra, &[(1, 1)]),
            ]
        );
    }

    fn suggestion(
        path: &str,
        number: (u16, u16),
        on_tmdb: bool,
        suggested: (u16, u16),
    ) -> Suggestion {
        let episode = |(s, n)| (SeasonNumber::new(s), EpisodeNumber::new(n));
        Suggestion {
            path: path.to_owned(),
            number: episode(number),
            on_tmdb,
            suggested: episode(suggested),
        }
    }

    #[test]
    fn a_title_of_one_other_episode_is_suggested() {
        let show = titled_show(&[
            (1, 1, "Pilot"),
            (1, 2, "Two"),
            (1, 2, "Two"),
            (1, 2, "Deux"),
            (1, 3, "Same"),
            (1, 4, "Same"),
            (1, 5, "Episode 5"),
            (1, 6, ""),
            (1, 8, "The Gift"),
            (1, 12, "The"),
            (1, 13, "The Web"),
            (1, 14, "1969"),
            (1, 15, "The Gift (2)"),
            (2, 1, "Return"),
        ]);
        let mut wrong = Vec::new();
        for (stem, expected) in [
            ("S01E01 - Two", Some(((1, 1), true, (1, 2)))),
            ("S01E01 - Deux", Some(((1, 1), true, (1, 2)))),
            ("S01E01-two", Some(((1, 1), true, (1, 2)))),
            ("S01E01 - Return", Some(((1, 1), true, (2, 1)))),
            ("S01E06 - Pilot", Some(((1, 6), true, (1, 1)))),
            ("S02E09 - Pilot", Some(((2, 9), false, (1, 1)))),
            ("S01E01 - 1969", Some(((1, 1), true, (1, 14)))),
            ("S01E08 - The Gift (2)", Some(((1, 8), true, (1, 15)))),
            ("S01E12 - The Web 1080p", Some(((1, 12), true, (1, 13)))),
            ("S01E01 - Pilot", None),
            ("S01E01", None),
            ("S01E01 - Nothing", None),
            ("S01E09 - Nothing", None),
            ("S01E01 - Same", None),
            ("S01E09 - Same", None),
            ("S01E03 - Same", None),
            ("S01E01 - Episode 5", None),
            ("S01E01-E02 - Return", None),
            ("S01E13-E14 - Pilot", None),
            ("S00E01 - Two", None),
            ("S01E01 - The 4K Revolution", None),
            ("S01E01 - The French Web of Lies", None),
            ("S01E01 - The Gift [Final]", None),
            ("S01E01 - The Gift (3)", None),
        ] {
            let file = format!("{stem}.mkv");
            let got = choose_show(&[("Show", &[&file])], &show, &[]);
            let expected =
                expected.map(|(number, known, other)| suggestion(&file, number, known, other));
            if !got[0].suggested.iter().eq(&expected) {
                wrong.push(stem);
            }
        }
        assert_eq!(wrong, [""; 0]);
    }

    #[test]
    fn a_suggested_file_takes_no_episode_from_another_file() {
        let show = titled_show(&[(1, 1, "Pilot"), (1, 2, "Two"), (1, 3, "Three")]);
        let files: &[&str] = &[
            "a S01E01 - Two.mkv",
            "b S01E01 - Pilot.mkv",
            "S01E03 - Two.mkv",
            "S01E09 - Two.mkv",
        ];
        let got = choose_show(&[("Show", files)], &show, &[]);
        assert_eq!(added(&got[0]), [(1, 1, "Show/b S01E01 - Pilot.mkv")]);
        assert_eq!(got[0].listed, []);
        assert_eq!(
            got[0].suggested,
            [
                suggestion(files[2], (1, 3), true, (1, 2)),
                suggestion(files[3], (1, 9), false, (1, 2)),
                suggestion(files[0], (1, 1), true, (1, 2)),
            ]
        );
        assert_eq!(got[0].undecided, 3);
    }

    /// The files, the recorded `(Episode number of season 1, file)`, the title TMDB gives 1x2, then
    /// the numbers added, the lines and the suggestions.
    type Kept = (
        &'static [&'static str],
        (u16, &'static str),
        &'static str,
        &'static [u16],
        Vec<ListedFile>,
        Vec<Suggestion>,
    );

    #[test]
    fn a_recorded_file_keeps_its_episode() {
        const TWO: &str = "S01E01 - Two.mkv";
        const NINE: &str = "S01E09 - Two.mkv";
        const RANGE: &str = "S01E01-E02.mkv";
        let flagged = || entry(TWO, FileIssue::OtherTitle, &[(1, 1)]);
        let rows: [Kept; 8] = [
            (&[TWO], (1, TWO), "Two", &[], vec![flagged()], vec![]),
            (&[TWO], (2, TWO), "Two", &[], vec![], vec![]),
            (&[TWO], (2, TWO), "Renamed", &[], vec![], vec![]),
            (&[NINE], (2, NINE), "Two", &[], vec![], vec![]),
            (
                &[TWO, "S01E01 - Pilot.mkv", "S01E02 - Two.mkv"],
                (2, TWO),
                "Two",
                &[1],
                vec![entry("S01E02 - Two.mkv", FileIssue::Extra, &[(1, 2)])],
                vec![],
            ),
            (&[RANGE], (1, RANGE), "Two", &[2], vec![], vec![]),
            (&[RANGE], (2, RANGE), "Two", &[1], vec![], vec![]),
            (
                &[TWO],
                (2, "other.mkv"),
                "Two",
                &[],
                vec![],
                vec![suggestion(TWO, (1, 1), true, (1, 2))],
            ),
        ];
        let mut wrong = Vec::new();
        for (row, (files, (number, file), title, numbers, listed, suggested)) in
            rows.into_iter().enumerate()
        {
            let show = titled_show(&[(1, 1, "Pilot"), (1, 2, title), (1, 3, "Three")]);
            let record = (
                SeasonNumber::new(1),
                EpisodeNumber::new(number),
                Some(format!("/data/tv/Show/{file}")),
            );
            let got = choose_show(&[("Show", files)], &show, &[record]);
            let added: Vec<_> = added(&got[0]).iter().map(|&(_, n, _)| n).collect();
            if added != numbers
                || got[0].listed != listed
                || got[0].suggested != suggested
                || got[0].undecided != suggested.len()
            {
                wrong.push(row);
            }
        }
        assert_eq!(wrong, [0; 0]);
    }

    #[test]
    fn unusable_files_are_listed_with_their_reason() {
        let mut files = [
            "trailer.mkv",
            "S02E01.mkv",
            "S00E01.mkv",
            "../S01E01.mkv",
            "Season 1/S01E01.MKV",
            "show.nfo",
            "poster.jpg",
            "S01E02.srt",
            "S01E02",
        ]
        .map(OsString::from)
        .to_vec();
        files.push(OsString::from_vec(b"x\xff S01E01.mkv".to_vec()));
        let got = choose(&[("Show", &files)], &[(0, 1, 1), (1, 1, 2)], &[]);
        assert_eq!(
            got[0].listed,
            [
                entry("../S01E01.mkv", FileIssue::BadName, &[]),
                entry("S00E01.mkv", FileIssue::Special, &[]),
                entry("S02E01.mkv", FileIssue::NotOnTmdb, &[(2, 1)]),
                entry("trailer.mkv", FileIssue::NoNumber, &[]),
                entry("x\u{fffd} S01E01.mkv", FileIssue::BadName, &[]),
            ]
        );
        assert_eq!(added(&got[0]), [(1, 1, "Show/Season 1/S01E01.MKV")]);
    }

    /// Show 7 is The Wire and Show 8 Fallout; TVDB id 80 finds Show 8, and 81 finds no Show.
    fn metadata() -> FakeMetadata {
        let shows = [
            summary(7, "The Wire", "2002-06-02"),
            summary(8, "Fallout", "2024-04-10"),
        ];
        let results = shows.to_vec();
        let shows = shows.map(|s| show(s, &[(0, 1, 1), (1, 1, 3)]));
        FakeMetadata {
            results,
            shows: Arc::new(Mutex::new(shows.into())),
            tvdb: BTreeMap::from([(80, 8), (81, 999)]),
            ..FakeMetadata::default()
        }
    }

    type Answer = Result<ShowFolder, ScanRefusal>;

    #[expect(clippy::unnecessary_wraps, reason = "a row is a folder or a refusal")]
    fn holding(tvdb_id: u32, files: &[&str]) -> Answer {
        Ok(ShowFolder {
            files: files.iter().map(PathBuf::from).collect(),
            tvdb_id: TvdbId::new(tvdb_id),
        })
    }

    fn folders<const N: usize>(rows: [(&str, Answer); N]) -> FakeFolders {
        FakeFolders {
            rows: rows.map(|(name, answer)| (name.into(), answer)).into(),
            ..FakeFolders::default()
        }
    }

    fn library_scan(
        metadata: &FakeMetadata,
        store: &FakeStore,
        folders: &FakeFolders,
    ) -> LibraryScan<FakeMetadata, FakeStore, FakeFolders> {
        let (metadata, store, folders) = (metadata.clone(), store.clone(), folders.clone());
        LibraryScan::new(metadata, store, folders, PathBuf::from("/data/tv"), clock)
    }

    fn scan(
        metadata: &FakeMetadata,
        store: &FakeStore,
        folders: &FakeFolders,
        by: &Principal,
    ) -> Result<Vec<ScannedFolder>, String> {
        let scan = library_scan(metadata, store, folders);
        block_on(scan.scan(by)).map_err(|error| error.to_string())
    }

    /// Confirms as the Admin.
    fn confirm(
        metadata: &FakeMetadata,
        store: &FakeStore,
        folders: &FakeFolders,
        request: &ConfirmFolder<'_>,
    ) -> Result<SavedShow, String> {
        let scan = library_scan(metadata, store, folders);
        let confirmed = block_on(scan.confirm(&admin(), request));
        confirmed.map(|c| c.saved).map_err(|e| e.to_string())
    }

    /// Previews as the Admin.
    fn preview(
        metadata: &FakeMetadata,
        store: &FakeStore,
        folders: &FakeFolders,
        show: u32,
        seen: &[(&str, usize)],
    ) -> Result<Vec<ScannedFolder>, String> {
        let scan = library_scan(metadata, store, folders);
        let show = TmdbId::new(show).expect("id");
        block_on(scan.preview(&admin(), show, seen)).map_err(|error| format!("{error:?}"))
    }

    fn request(
        folder: &str,
        files_seen: usize,
        show: u32,
        only: Option<bool>,
    ) -> ConfirmFolder<'_> {
        ConfirmFolder {
            folder,
            files_seen,
            show: TmdbId::new(show).expect("id"),
            picked: false,
            new_episodes_only: only,
            suggestions: None,
            accept_suggestions: None,
        }
    }

    /// Every Show row, path and choice of the store.
    fn state(store: &FakeStore) -> impl PartialEq + std::fmt::Debug + use<> {
        (
            store.rows.lock().expect("lock").clone(),
            store.paths.lock().expect("lock").clone(),
            store.wanted_from.lock().expect("lock").clone(),
        )
    }

    fn paths(store: &FakeStore) -> Vec<(u16, u16, String)> {
        let paths = store.paths.lock().expect("lock");
        let paths = paths.iter();
        paths
            .map(|((_, season, number), path)| (season.get(), number.get(), path.clone()))
            .collect()
    }

    fn log(store: &FakeStore) -> Vec<&'static str> {
        store.log.lock().expect("lock").clone()
    }

    fn refused(refusal: ScanRefusal) -> Result<SavedShow, String> {
        Err(Error::ScanRefused(refusal).to_string())
    }

    /// Show metadata where The Wire's Episodes 1x1 to 1x3 are titled, and that Show.
    fn titled_wire() -> (FakeMetadata, Show) {
        let metadata = metadata();
        let mut wire = titled_show(&[(1, 1, "Pilot"), (1, 2, "Two"), (1, 3, "Three")]);
        wire.summary = summary(7, "The Wire", "2002-06-02");
        metadata.shows.lock().expect("lock")[0] = wire.clone();
        (metadata, wire)
    }

    #[test]
    fn a_save_leaves_out_and_counts_suggested_files() {
        const PILOT: &str = "S01E01 - Pilot.mkv";
        const TWO: &str = "S01E03 - Two.mkv";
        let (metadata, _) = titled_wire();
        let folders = folders([("the_wire_2002", holding(0, &[PILOT, TWO]))]);
        let exact = [suggestion(TWO, (1, 3), true, (1, 2))];
        let other = [suggestion(TWO, (1, 3), true, (1, 1))];
        let asked = |suggestions| ConfirmFolder {
            suggestions,
            ..request("the_wire_2002", 2, 7, Some(false))
        };
        for suggestions in [&[][..], &exact, &other] {
            let store = FakeStore::default();
            let scan = library_scan(&metadata, &store, &folders);

            let got = block_on(scan.confirm(&admin(), &asked(Some(suggestions)))).expect("confirm");

            let pilot = format!("/data/tv/the_wire_2002/{PILOT}");
            assert_eq!(paths(&store), [(1, 1, pilot)], "{suggestions:?}");
            assert_eq!(got.undecided, 1, "{suggestions:?}");
        }

        let store = FakeStore::default();
        let before = state(&store);
        let got = confirm(&metadata, &store, &folders, &asked(None));
        assert_eq!(got, refused(ScanRefusal::SuggestionsNotShown));
        assert_eq!(state(&store), before);
        assert_eq!(log(&store), [""; 0]);
    }

    #[test]
    fn a_file_shown_with_a_suggestion_that_is_gone_is_not_saved() {
        const PILOT: &str = "S01E01 - Pilot.mkv";
        const TWO: &str = "S01E02 - Two.mkv";
        let (metadata, wire) = titled_wire();
        let shown = [suggestion(PILOT, (1, 1), true, (1, 2))];
        let asked = ConfirmFolder {
            suggestions: Some(&shown),
            ..request("the_wire_2002", 1, 7, Some(false))
        };
        let run = |store: &FakeStore, file: &str| {
            let folders = folders([("the_wire_2002", holding(0, &[file]))]);
            let scan = library_scan(&metadata, store, &folders);
            block_on(scan.confirm(&admin(), &asked))
                .expect("confirm")
                .undecided
        };

        let store = FakeStore::default();
        assert_eq!(run(&store, PILOT), 1);
        assert_eq!(paths(&store), []);

        let store = FakeStore::default();
        block_on(store.insert_show(&wire)).expect("insert");
        store.rows.lock().expect("lock").get_mut(&7).expect("row").1[2].1 = true;
        let path = format!("/data/tv/the_wire_2002/{PILOT}");
        let third = (7, SeasonNumber::new(1), EpisodeNumber::new(3));
        store.paths.lock().expect("lock").insert(third, path);
        let before = paths(&store);
        assert_eq!(run(&store, PILOT), 0);
        assert_eq!(paths(&store), before);

        let store = FakeStore::default();
        assert_eq!(run(&store, TWO), 0);
        let path = format!("/data/tv/the_wire_2002/{TWO}");
        assert_eq!(paths(&store), [(1, 2, path)]);
    }

    const THREE_WIRE_FOLDERS: [(&str, &[&str]); 3] = [
        (
            "The Wire (2002)",
            &["S01E01 - Two.mkv", "S01E02 - Pilot.mkv"],
        ),
        ("The_Wire_2002", &["S01E02.mkv"]),
        ("the_wire_2002", &["S01E09 - Three.mkv"]),
    ];

    fn three_wire_folders() -> FakeFolders {
        folders(THREE_WIRE_FOLDERS.map(|(name, files)| (name, holding(0, files))))
    }

    #[test]
    fn each_answer_gives_its_own_counts_and_lists() {
        let (metadata, wire) = titled_wire();
        let row = |name: &str, files, to_add, suggested, accepted, rejected| {
            let answer = |(to_add, listed)| AnswerOutcome { to_add, listed };
            ScannedFolder {
                name: name.to_owned(),
                files: Some(files),
                outcome: FolderOutcome::Matched {
                    show: wire.summary.clone(),
                    wanted: None,
                    to_add,
                    listed: vec![],
                    suggested,
                    answers: Some(Box::new(Answers {
                        accepted: answer(accepted),
                        rejected: answer(rejected),
                    })),
                },
            }
        };
        let (two, pilot) = ("S01E01 - Two.mkv", "S01E02 - Pilot.mkv");
        let first = row(
            "The Wire (2002)",
            2,
            0,
            vec![
                suggestion(two, (1, 1), true, (1, 2)),
                suggestion(pilot, (1, 2), true, (1, 1)),
            ],
            (2, vec![]),
            (
                1,
                vec![
                    entry(two, FileIssue::OtherTitle, &[(1, 1)]),
                    entry(pilot, FileIssue::Extra, &[(1, 2)]),
                    entry(pilot, FileIssue::OtherTitle, &[(1, 2)]),
                ],
            ),
        );
        let second = row(
            "The_Wire_2002",
            1,
            1,
            vec![],
            (0, vec![entry("S01E02.mkv", FileIssue::Extra, &[(1, 2)])]),
            (1, vec![]),
        );
        let third = row(
            "the_wire_2002",
            1,
            0,
            vec![suggestion("S01E09 - Three.mkv", (1, 9), false, (1, 3))],
            (1, vec![]),
            (
                0,
                vec![entry("S01E09 - Three.mkv", FileIssue::NotOnTmdb, &[(1, 9)])],
            ),
        );
        let mut all = three_wire_folders();
        let fallout = ("fallout_2024".into(), holding(0, &["S01E01.mkv"]));
        all.rows.push(fallout);
        let store = FakeStore::default();

        let got = scan(&metadata, &store, &all, &admin());

        let fallout = fallout_row("fallout_2024", 1, 1, vec![]);
        let rows = vec![first.clone(), second.clone(), fallout, third.clone()];
        assert_eq!(got, Ok(rows));
        let seen = THREE_WIRE_FOLDERS.map(|(name, files)| (name, files.len()));
        let got = preview(&metadata, &store, &three_wire_folders(), 7, &seen);
        assert_eq!(got, Ok(vec![first, second, third]));
    }

    #[test]
    fn a_save_does_what_its_answer_showed() {
        let (metadata, _) = titled_wire();
        let folders = three_wire_folders();
        let scanned = scan(&metadata, &FakeStore::default(), &folders, &admin()).expect("scan");
        let path = |file: &str| format!("/data/tv/{file}");
        let two = path("The Wire (2002)/S01E01 - Two.mkv");
        let pilot = path("The Wire (2002)/S01E02 - Pilot.mkv");
        let numbered = path("The_Wire_2002/S01E02.mkv");
        let three = path("the_wire_2002/S01E09 - Three.mkv");
        for (accept, backward, expected) in [
            (
                true,
                false,
                vec![(1, 1, &pilot), (1, 2, &two), (1, 3, &three)],
            ),
            (
                true,
                true,
                vec![(1, 1, &pilot), (1, 2, &numbered), (1, 3, &three)],
            ),
            (false, false, vec![(1, 1, &two), (1, 2, &pilot)]),
            (false, true, vec![(1, 1, &two), (1, 2, &numbered)]),
        ] {
            let store = FakeStore::default();
            let mut rows: Vec<_> = scanned.iter().collect();
            if backward {
                rows.reverse();
            }
            // The folder that gets a shared Episode depends on the order, so only sums compare.
            let (mut added, mut shown_to_add) = (0, 0);
            for row in rows {
                let FolderOutcome::Matched {
                    suggested,
                    answers: Some(answers),
                    ..
                } = &row.outcome
                else {
                    unreachable!("every folder of the Show has answers");
                };
                let answer = if accept {
                    &answers.accepted
                } else {
                    &answers.rejected
                };
                shown_to_add += answer.to_add;
                let asked = ConfirmFolder {
                    suggestions: Some(suggested),
                    accept_suggestions: Some(accept),
                    ..request(&row.name, row.files.expect("files"), 7, Some(false))
                };
                let scan = library_scan(&metadata, &store, &folders);
                let got = block_on(scan.confirm(&admin(), &asked)).expect("confirm");
                assert_eq!(got.undecided, 0, "{accept} {backward} {}", row.name);
                added += got.saved.added;
            }
            assert_eq!(added, shown_to_add, "{accept} {backward}");
            assert_eq!(added, if accept { 3 } else { 2 }, "{accept} {backward}");
            let expected: Vec<_> = expected
                .into_iter()
                .map(|(season, number, path)| (season, number, path.clone()))
                .collect();
            assert_eq!(paths(&store), expected, "{accept} {backward}");
            if accept && !backward {
                let got = scan(&metadata, &store, &folders, &admin()).expect("scan");
                let mut listed = Vec::new();
                for row in got {
                    let FolderOutcome::Matched {
                        listed: lines,
                        suggested,
                        answers,
                        ..
                    } = row.outcome
                    else {
                        unreachable!("every folder has a Show");
                    };
                    assert_eq!((suggested, answers), (vec![], None), "{}", row.name);
                    listed.extend(lines);
                }
                let extra = entry("S01E02.mkv", FileIssue::Extra, &[(1, 2)]);
                assert_eq!(listed, [extra]);
            }
        }
    }

    #[test]
    fn an_accepted_file_can_be_the_extra_one() {
        const TWO: &str = "S01E01 - Two.mkv";
        const THIRD: &str = "S01E03 - Two.mkv";
        const WRONG: &str = "S01E02 - Wrong.mkv";
        let show = titled_show(&[(1, 1, "Pilot"), (1, 2, "Two"), (1, 3, "Three")]);
        let review = Review {
            shown: None,
            accept: Some(true),
        };
        let extra = |path| entry(path, FileIssue::Extra, &[(1, 2)]);
        let other = |path| entry(path, FileIssue::OtherTitle, &[(1, 2)]);
        let elsewhere = (
            SeasonNumber::new(1),
            EpisodeNumber::new(2),
            Some("/data/tv/Show/other.mkv".to_owned()),
        );
        for (files, stored, from, listed) in [
            (&[TWO, THIRD][..], &[][..], Some(TWO), vec![extra(THIRD)]),
            (
                &["S01E02.mkv", THIRD],
                &[],
                Some("S01E02.mkv"),
                vec![extra(THIRD)],
            ),
            (
                &[WRONG, THIRD],
                &[],
                Some(THIRD),
                vec![extra(WRONG), other(WRONG)],
            ),
            (&[TWO], &[elsewhere], None, vec![]),
        ] {
            let folder = ShowFolder {
                files: files.iter().map(PathBuf::from).collect(),
                tvdb_id: None,
            };

            let got = choose_files(
                Path::new("/data/tv"),
                &[("Show", &folder)],
                &show,
                stored,
                &review,
            );

            let from = from.map(|file| format!("Show/{file}"));
            let from: Vec<_> = from.iter().map(|path| (1, 2, path.as_str())).collect();
            assert_eq!(added(&got[0]), from, "{files:?}");
            assert_eq!(got[0].listed, listed, "{files:?}");
        }
    }

    #[test]
    fn an_answer_covers_only_the_same_suggestion() {
        const TWO: &str = "S01E03 - Two.mkv";
        const GONE: &str = "S01E02 - Two.mkv";
        const MISSING: &str = "S01E09 - Two.mkv";
        const FIRST: &str = "S01E01 - Two.mkv";
        let (metadata, wire) = titled_wire();
        let run = |store: &FakeStore, file: &str, shown: Option<&[Suggestion]>, accept| {
            let folders = folders([("the_wire_2002", holding(0, &[file]))]);
            let asked = ConfirmFolder {
                suggestions: shown,
                accept_suggestions: Some(accept),
                ..request("the_wire_2002", 1, 7, Some(false))
            };
            let scan = library_scan(&metadata, store, &folders);
            let got = block_on(scan.confirm(&admin(), &asked));
            got.map(|c| c.undecided).map_err(|e| e.to_string())
        };
        let path = |file: &str| format!("/data/tv/the_wire_2002/{file}");
        let exact = suggestion(TWO, (1, 3), true, (1, 2));
        for (accept, number) in [(true, 2), (false, 3)] {
            for shown in [
                vec![],
                vec![suggestion("other.mkv", (1, 3), true, (1, 2))],
                vec![suggestion(TWO, (1, 1), true, (1, 2))],
                vec![suggestion(TWO, (1, 3), false, (1, 2))],
                vec![suggestion(TWO, (1, 3), true, (1, 1))],
            ] {
                let store = FakeStore::default();
                let got = run(&store, TWO, Some(&shown), accept);
                assert_eq!(paths(&store), [], "{accept} {shown:?}");
                assert_eq!(got, Ok(1), "{accept} {shown:?}");
            }

            let store = FakeStore::default();
            let got = run(&store, TWO, Some(std::slice::from_ref(&exact)), accept);
            assert_eq!(paths(&store), [(1, number, path(TWO))], "{accept}");
            assert_eq!(got, Ok(0), "{accept}");

            let store = FakeStore::default();
            let before = state(&store);
            let got = run(&store, TWO, None, accept);
            let refusal = Error::ScanRefused(ScanRefusal::SuggestionsNotShown);
            assert_eq!(got, Err(refusal.to_string()), "{accept}");
            assert_eq!(state(&store), before, "{accept}");

            let store = FakeStore::default();
            let gone = [suggestion(GONE, (1, 2), true, (1, 1))];
            let got = run(&store, GONE, Some(&gone), accept);
            assert_eq!(paths(&store), [], "{accept}");
            assert_eq!(got, Ok(1), "{accept}");

            let store = FakeStore::default();
            block_on(store.insert_show(&wire)).expect("insert");
            store.rows.lock().expect("lock").get_mut(&7).expect("row").1[0].1 = true;
            let one = (7, SeasonNumber::new(1), EpisodeNumber::new(1));
            store.paths.lock().expect("lock").insert(one, path(TWO));
            let got = run(&store, TWO, Some(std::slice::from_ref(&exact)), accept);
            assert_eq!(paths(&store), [(1, 1, path(TWO))], "{accept}");
            assert_eq!(got, Ok(0), "{accept}");
        }

        let first = suggestion(FIRST, (1, 1), true, (1, 2));
        let both = [first.clone(), exact];
        for (shown, undecided) in [(&both[..], 0), (std::slice::from_ref(&first), 1)] {
            let folders = folders([("the_wire_2002", holding(0, &[FIRST, TWO]))]);
            let asked = ConfirmFolder {
                suggestions: Some(shown),
                accept_suggestions: Some(true),
                ..request("the_wire_2002", 2, 7, Some(false))
            };
            let store = FakeStore::default();
            let scan = library_scan(&metadata, &store, &folders);
            let got = block_on(scan.confirm(&admin(), &asked)).expect("confirm");
            assert_eq!(paths(&store), [(1, 2, path(FIRST))], "{shown:?}");
            assert_eq!(got.undecided, undecided, "{shown:?}");
        }

        let store = FakeStore::default();
        let shown = [suggestion(MISSING, (1, 9), false, (1, 2))];
        let got = run(&store, MISSING, Some(&shown), false);
        assert_eq!(paths(&store), []);
        assert_eq!(got, Ok(0));
    }

    /// Each folder's name, file count, and Show id or reason to check it.
    type Seen = Vec<(String, Option<usize>, Result<u32, ToCheck>)>;

    fn seen(metadata: &FakeMetadata, folders: &FakeFolders) -> Seen {
        seen_with(metadata, &FakeStore::default(), folders)
    }

    fn seen_with(metadata: &FakeMetadata, store: &FakeStore, folders: &FakeFolders) -> Seen {
        outcomes(scan(metadata, store, folders, &admin()).expect("scan"))
    }

    fn outcomes(scanned: Vec<ScannedFolder>) -> Seen {
        let outcome = |outcome| match outcome {
            FolderOutcome::Matched { show, .. } => Ok(show.id.get()),
            FolderOutcome::ToCheck(reason) => Err(reason),
        };
        let row = |f: ScannedFolder| (f.name, f.files, outcome(f.outcome));
        scanned.into_iter().map(row).collect()
    }

    fn row(name: &str, files: usize, outcome: Result<u32, ToCheck>) -> Seen {
        vec![(name.to_owned(), Some(files), outcome)]
    }

    fn asked(metadata: &FakeMetadata) -> Vec<(String, u16)> {
        metadata.by_year.lock().expect("lock").clone()
    }

    /// The Wire with Episodes 1 and 2 in the Library, Episode 1 at a recorded path.
    fn subscribed() -> FakeStore {
        let store = FakeStore::default();
        let wire = show(summary(7, "The Wire", "2002-06-02"), &[(1, 1, 3)]);
        block_on(store.insert_show(&wire)).expect("insert");
        for (_, in_library) in
            &mut store.rows.lock().expect("lock").get_mut(&7).expect("row").1[..2]
        {
            *in_library = true;
        }
        let path = "/data/tv/the_wire_2002/b S01E01.mkv".to_owned();
        let pilot = (7, SeasonNumber::new(1), EpisodeNumber::new(1));
        store.paths.lock().expect("lock").insert(pilot, path);
        store
    }

    /// A store with one recorded Episode file per `(Show, folder of the Library)`.
    fn recorded(records: &[(u32, &str)]) -> FakeStore {
        let store = FakeStore::default();
        for &(id, folder) in records {
            let new = show(summary(id, "", ""), &[(1, 1, 1)]);
            block_on(store.insert_show(&new)).expect("insert");
            store
                .rows
                .lock()
                .expect("lock")
                .get_mut(&id)
                .expect("row")
                .1[0]
                .1 = true;
            let pilot = (id, SeasonNumber::new(1), EpisodeNumber::new(1));
            let path = format!("/data/tv/{folder}/S01E01.mkv");
            store.paths.lock().expect("lock").insert(pilot, path);
        }
        store
    }

    #[test]
    fn a_recorded_file_names_the_show_before_the_nfo_and_the_name() {
        for (name, tvdb_id, without) in [
            ("The Wire", 0, Err(ToCheck::NoMatch)),
            ("the_wire_2002", 80, Ok(8)),
            ("fallout_2024", 0, Ok(8)),
        ] {
            let folders = folders([(name, holding(tvdb_id, &[]))]);
            let metadata_with = metadata();
            let got = seen_with(&metadata_with, &recorded(&[(7, name)]), &folders);
            assert_eq!(got, row(name, 0, Ok(7)), "{name}");
            assert_eq!(*metadata_with.finds.lock().expect("lock"), [], "{name}");
            assert_eq!(asked(&metadata_with), [], "{name}");
            assert_eq!(seen(&metadata(), &folders), row(name, 0, without), "{name}");
        }
    }

    #[test]
    fn records_count_for_one_show_in_the_whole_folder_name() {
        let both = |folder| [(7, folder), (8, folder)];
        for (name, tvdb_id, records, expected) in [
            ("The Wire", 0, &[(7, "The Wire")][..], Ok(7)),
            ("The Wire", 0, &[(7, "The Wire 2")], Err(ToCheck::NoMatch)),
            ("Vault", 0, &both("Vault"), Err(ToCheck::NoMatch)),
            ("Vault", 80, &both("Vault"), Ok(8)),
            ("fallout_2024", 0, &both("fallout_2024"), Ok(8)),
        ] {
            let folders = folders([(name, holding(tvdb_id, &[]))]);
            let got = seen_with(&metadata(), &recorded(records), &folders);
            assert_eq!(got, row(name, 0, expected), "{name} {tvdb_id} {records:?}");
        }
    }

    #[test]
    fn a_recorded_show_that_tmdb_lacks_falls_back_to_the_name() {
        for (id, expected, calls) in [(999, 8, &[999, 8][..]), (7, 7, &[7])] {
            let folders = folders([("fallout_2024", holding(0, &[]))]);
            let metadata = metadata();
            let got = seen_with(&metadata, &recorded(&[(id, "fallout_2024")]), &folders);
            assert_eq!(got, row("fallout_2024", 0, Ok(expected)), "{id}");
            let shown = metadata.calls.lock().expect("lock");
            let shown: Vec<_> = shown.iter().map(|id| id.get()).collect();
            assert_eq!(shown, calls, "{id}");
        }
    }

    #[test]
    fn records_are_found_under_any_spelling_of_the_library_root() {
        for (root, expected) in [("/data//tv/", Ok(7)), ("/other", Err(ToCheck::NoMatch))] {
            let folders = folders([("The Wire", holding(0, &[]))]);
            let store = recorded(&[(7, "The Wire")]);
            let scan = LibraryScan::new(metadata(), store, folders, PathBuf::from(root), clock);
            let got = outcomes(block_on(scan.scan(&admin())).expect("scan"));
            assert_eq!(got, row("The Wire", 0, expected), "{root}");
        }
    }

    #[test]
    fn a_save_matches_a_folder_by_its_recorded_files() {
        let folders = folders([("The Wire", holding(0, &["S01E02.mkv"]))]);
        let store = recorded(&[(7, "The Wire")]);
        let request = request("The Wire", 1, 7, None);
        let got = confirm(&metadata(), &store, &folders, &request);
        assert_eq!(got.map(|saved| saved.added), Ok(1));
    }

    #[test]
    fn a_save_of_another_show_than_the_recorded_one_saves_nothing() {
        let folders = folders([("fallout_2024", holding(0, &["S01E01.mkv"]))]);
        let store = recorded(&[(7, "fallout_2024")]);
        let before = state(&store);
        let request = request("fallout_2024", 1, 8, Some(false));
        let got = confirm(&metadata(), &store, &folders, &request);
        assert_eq!(got, refused(ScanRefusal::MatchChanged));
        assert_eq!(log(&store), [""; 0]);
        assert_eq!(state(&store), before);
    }

    #[test]
    fn unsubscribing_forgets_the_recorded_files() {
        let folders = folders([("The Wire", holding(0, &[]))]);
        let store = recorded(&[(7, "The Wire")]);
        assert_eq!(
            seen_with(&metadata(), &store, &folders),
            row("The Wire", 0, Ok(7))
        );
        let wire = show(summary(7, "The Wire", "2002-06-02"), &[(1, 1, 3)]);
        block_on(store.delete_show(wire.summary.id)).expect("delete");
        block_on(store.insert_show(&wire)).expect("insert");
        let got = seen_with(&metadata(), &store, &folders);
        assert_eq!(got, row("The Wire", 0, Err(ToCheck::NoMatch)));
    }

    #[test]
    fn scan_lists_each_folder_with_its_file_count() {
        let videos = ["S01E01.mkv", "show.nfo", "poster.jpg", "trailer.mp4"];
        let mut folders = folders([
            ("the_wire_2002", holding(0, &videos)),
            ("empty", holding(0, &[])),
            ("Unknown_2001", holding(0, &videos)),
        ]);
        let bad = OsString::from_vec(b"x\xff_2002".to_vec());
        folders.rows.insert(0, (bad, holding(80, &videos)));
        let metadata = metadata();
        let expected = [
            row("Unknown_2001", 2, Err(ToCheck::NoMatch)),
            row("empty", 0, Err(ToCheck::NoMatch)),
            row("the_wire_2002", 2, Ok(7)),
            row("x\u{fffd}_2002", 2, Err(ToCheck::BadName)),
        ];
        assert_eq!(seen(&metadata, &folders), expected.concat());
        assert_eq!(*metadata.finds.lock().expect("lock"), []);
        let titles = [("Unknown".to_owned(), 2001), ("the wire".to_owned(), 2002)];
        assert_eq!(asked(&metadata), titles);
    }

    #[test]
    fn unmatched_unreadable_and_bad_names_are_to_check() {
        for refusal in [ScanRefusal::FolderMissing, ScanRefusal::FolderUnreadable] {
            let folders = folders([
                ("Fallout_2024", holding(0, &[])),
                ("b", Err(refusal)),
                ("the_wire_2002", holding(0, &[])),
            ]);
            let mut expected = row("Fallout_2024", 0, Ok(8));
            expected.push(("b".to_owned(), None, Err(ToCheck::Unreadable)));
            expected.extend(row("the_wire_2002", 0, Ok(7)));
            assert_eq!(seen(&metadata(), &folders), expected, "{refusal}");
        }
    }

    #[test]
    fn library_problems_refuse_the_scan() {
        let none = FakeFolders::default();
        let mut cases = vec![(ScanRefusal::LibraryEmpty, none.clone())];
        for refusal in [ScanRefusal::LibraryMissing, ScanRefusal::LibraryUnreadable] {
            let names = FakeFolders {
                refusal: Some(refusal),
                ..none.clone()
            };
            let read = folders([("a", holding(0, &[])), ("b", Err(refusal))]);
            cases.extend([(refusal, names), (refusal, read)]);
        }
        for (refusal, folders) in cases {
            let got = scan(&metadata(), &FakeStore::default(), &folders, &admin());
            assert_eq!(got, Err(refusal.to_string()));
        }
    }

    #[test]
    fn user_cannot_scan() {
        let folders = folders([("the_wire_2002", holding(80, &[]))]);
        let metadata = metadata();
        let got = scan(&metadata, &FakeStore::default(), &folders, &alice());
        assert_eq!(got, Err(Error::Forbidden.to_string()));
        assert_eq!(folders.calls.load(Ordering::SeqCst), 0);
        assert_eq!(asked(&metadata), []);
        assert_eq!(*metadata.finds.lock().expect("lock"), []);
        assert_eq!(*metadata.calls.lock().expect("lock"), []);
    }

    #[test]
    fn nfo_id_wins_over_the_folder_name() {
        let folders = folders([("the_wire_2002", holding(80, &[]))]);
        let metadata = metadata();
        assert_eq!(seen(&metadata, &folders), row("the_wire_2002", 0, Ok(8)));
        assert_eq!(asked(&metadata), []);
    }

    #[test]
    fn nfo_id_without_a_show_falls_back_to_the_title() {
        for (name, tvdb_id, expected) in [
            ("the_wire_2002", 99, Ok(7)),
            ("the_wire_2002", 81, Ok(7)),
            ("Nothing_1999", 99, Err(ToCheck::NoMatch)),
        ] {
            let folders = folders([(name, holding(tvdb_id, &[]))]);
            let got = seen(&metadata(), &folders);
            assert_eq!(got, row(name, 0, expected), "{name} {tvdb_id}");
        }
    }

    #[test]
    fn only_one_same_title_and_year_matches() {
        let wire = |id| summary(id, "The Wire", "2002-06-02");
        let late = |id| summary(id, "The Wire", "2003-01-01");
        let undated = |id| summary(id, "The Wire", "");
        let other = |id| summary(id, "The Wired", "2002-06-02");
        let dotted = summary(7, "THE.WIRE!", "2002-06-02");
        let mixed = vec![late(8), undated(9), other(10), wire(7)];
        for (label, results, matched) in [
            ("none", vec![], false),
            ("one", vec![wire(7)], true),
            ("two ids", vec![wire(7), wire(8)], false),
            ("one id twice", vec![wire(7), wire(7)], true),
            ("other year", vec![late(7)], false),
            ("no date", vec![undated(7)], false),
            ("other title", vec![other(7)], false),
            ("among wrong ones", mixed, true),
            ("case and punctuation", vec![dotted], true),
        ] {
            let folders = folders([("the_wire_2002", holding(0, &[]))]);
            let metadata = FakeMetadata {
                results,
                ..metadata()
            };
            let expected = matched.then_some(7).ok_or(ToCheck::NoMatch);
            let got = seen(&metadata, &folders);
            assert_eq!(got, row("the_wire_2002", 0, expected), "{label}");
        }
    }

    #[test]
    fn folder_without_a_year_asks_tmdb_nothing() {
        let metadata = metadata();
        let got = seen(&metadata, &folders([("The Wire", holding(0, &[]))]));
        assert_eq!(asked(&metadata), []);
        assert_eq!(got, row("The Wire", 0, Err(ToCheck::NoMatch)));
    }

    #[test]
    fn a_title_match_without_a_show_is_to_check() {
        // TMDB finds an id it then has no Show for.
        let metadata = FakeMetadata {
            results: vec![summary(999, "The Wire", "2002-06-02")],
            ..metadata()
        };
        let got = seen(&metadata, &folders([("the_wire_2002", holding(0, &[]))]));
        assert_eq!(asked(&metadata), [("the wire".to_owned(), 2002)]);
        assert_eq!(got, row("the_wire_2002", 0, Err(ToCheck::NoMatch)));
    }

    #[test]
    fn a_new_show_counts_episodes_and_lists_specials() {
        let special = entry("S00E01.mkv", FileIssue::Special, &[]);
        for (files, expected, listed) in [
            (&["S01E01-E03.mkv"][..], 3, vec![]),
            (&["S00E01.mkv", "S01E01.mkv"][..], 1, vec![special]),
        ] {
            let folders = folders([("the_wire_2002", holding(0, files))]);
            let got = scan(&metadata(), &FakeStore::default(), &folders, &admin());
            let outcome = FolderOutcome::Matched {
                show: summary(7, "The Wire", "2002-06-02"),
                wanted: None,
                to_add: expected,
                listed,
                suggested: vec![],
                answers: None,
            };
            assert_eq!(got.expect("scan")[0].outcome, outcome, "{files:?}");
        }
    }

    #[test]
    fn a_subscribed_show_counts_only_new_episodes() {
        let files = ["a S01E01.mkv", "b S01E01.mkv", "S01E02.mkv", "S01E03.mkv"];
        let date = AirDate::parse("2024-01-01").expect("date");
        for wanted in [WantedEpisodes::Everything, WantedEpisodes::AiringFrom(date)] {
            let store = subscribed();
            block_on(store.set_wanted_episodes(TmdbId::new(7).expect("id"), wanted)).expect("set");
            let folders = folders([("the_wire_2002", holding(0, &files))]);
            let got = scan(&metadata(), &store, &folders, &admin());
            let outcome = FolderOutcome::Matched {
                show: summary(7, "The Wire", "2002-06-02"),
                wanted: Some(wanted),
                to_add: 1,
                listed: vec![entry(files[0], FileIssue::Extra, &[(1, 1)])],
                suggested: vec![],
                answers: None,
            };
            assert_eq!(got.expect("scan")[0].outcome, outcome);
        }
    }

    fn matched_row(
        show: ShowSummary,
        wanted: Option<WantedEpisodes>,
        name: &str,
        files: usize,
        to_add: usize,
        listed: Vec<ListedFile>,
    ) -> ScannedFolder {
        ScannedFolder {
            name: name.to_owned(),
            files: Some(files),
            outcome: FolderOutcome::Matched {
                show,
                wanted,
                to_add,
                listed,
                suggested: vec![],
                answers: None,
            },
        }
    }

    /// A row of Fallout as scanned with no Subscription.
    fn fallout_row(
        name: &str,
        files: usize,
        to_add: usize,
        listed: Vec<ListedFile>,
    ) -> ScannedFolder {
        let fallout = summary(8, "Fallout", "2024-04-10");
        matched_row(fallout, None, name, files, to_add, listed)
    }

    fn pilot_is_extra() -> Vec<ListedFile> {
        vec![entry("S01E01.mkv", FileIssue::Extra, &[(1, 1)])]
    }

    #[test]
    fn folders_of_an_unsubscribed_show_are_matched() {
        let first = ("Fallout (2024)", holding(0, &["S01E01.mkv"]));
        let second = ("fallout_2024", holding(0, &["S01E01.mkv", "S01E02.mkv"]));
        let third = ("Fallout_2024", holding(0, &["S01E03.mkv"]));
        let scanned = |folders| scan(&metadata(), &FakeStore::default(), &folders, &admin());
        let one = fallout_row("Fallout (2024)", 1, 1, vec![]);
        let two = fallout_row("fallout_2024", 2, 1, pilot_is_extra());
        let three = fallout_row("Fallout_2024", 1, 1, vec![]);

        let got = scanned(folders([first.clone(), second.clone()]));
        assert_eq!(got, Ok(vec![one.clone(), two.clone()]));

        let got = scanned(folders([first.clone(), second, third]));
        assert_eq!(got, Ok(vec![one.clone(), three, two]));

        let got = scanned(folders([first]));
        assert_eq!(got, Ok(vec![one]));
    }

    #[test]
    fn folders_are_grouped_by_show_however_matched() {
        let folders = folders([
            ("Vault", holding(80, &["S01E01.mkv"])),
            ("fallout_2024", holding(0, &["S01E01.mkv"])),
        ]);
        let expected = vec![
            fallout_row("Vault", 1, 1, vec![]),
            fallout_row("fallout_2024", 1, 0, pilot_is_extra()),
        ];
        let got = scan(&metadata(), &FakeStore::default(), &folders, &admin());
        assert_eq!(got, Ok(expected));
    }

    #[test]
    fn a_folder_of_another_show_stays_out_of_the_group() {
        let folders = folders([
            ("Fallout (2024)", holding(0, &["S01E01.mkv"])),
            ("The Wire (2002)", holding(0, &["S01E01.mkv"])),
            ("fallout_2024", holding(0, &["S01E01.mkv"])),
        ]);
        let wire = summary(7, "The Wire", "2002-06-02");
        let expected = vec![
            fallout_row("Fallout (2024)", 1, 1, vec![]),
            matched_row(wire, None, "The Wire (2002)", 1, 1, vec![]),
            fallout_row("fallout_2024", 1, 0, pilot_is_extra()),
        ];
        let got = scan(&metadata(), &FakeStore::default(), &folders, &admin());
        assert_eq!(got, Ok(expected));
    }

    #[test]
    fn saving_the_folders_of_a_show_in_either_order_adds_the_previewed_episodes() {
        let (full, sample) = ("fallout_2024", "Fallout (2024)");
        let folders = folders([
            (sample, holding(0, &["Sample/S01E01.mkv", "S01E02.mkv"])),
            (full, holding(0, &["S01E01.mkv", "S01E03.mkv"])),
        ]);
        let extra = entry("Sample/S01E01.mkv", FileIssue::Extra, &[(1, 1)]);
        let expected = vec![
            fallout_row(sample, 2, 1, vec![extra]),
            fallout_row(full, 2, 2, vec![]),
        ];
        let got = scan(&metadata(), &FakeStore::default(), &folders, &admin());
        assert_eq!(got, Ok(expected));

        let save = |store: &FakeStore, name| {
            let request = request(name, 2, 8, Some(false));
            confirm(&metadata(), store, &folders, &request).map(|saved| saved.added)
        };
        let path = |file: &str| format!("/data/tv/{file}");
        let sample_pilot = (1, 1, path("Fallout (2024)/Sample/S01E01.mkv"));
        let full_pilot = (1, 1, path("fallout_2024/S01E01.mkv"));
        let second = (1, 2, path("Fallout (2024)/S01E02.mkv"));
        let third = (1, 3, path("fallout_2024/S01E03.mkv"));
        for (order, pilot) in [
            ([sample, full], &sample_pilot),
            ([full, sample], &full_pilot),
        ] {
            let store = FakeStore::default();
            assert_eq!(order.map(|name| save(&store, name)), [Ok(2), Ok(1)]);
            let all = [pilot.clone(), second.clone(), third.clone()];
            assert_eq!(paths(&store), all, "{order:?}");
        }
        for (name, own) in [
            (sample, [sample_pilot, second]),
            (full, [full_pilot, third]),
        ] {
            let store = FakeStore::default();
            assert_eq!(save(&store, name), Ok(2), "{name}");
            assert_eq!(paths(&store), own, "{name}");
        }
    }

    fn airing() -> WantedEpisodes {
        WantedEpisodes::AiringFrom(AirDate::parse("2024-01-01").expect("date"))
    }

    /// `subscribed`, wanting `airing` Episodes.
    fn subscribed_airing() -> FakeStore {
        let store = subscribed();
        block_on(store.set_wanted_episodes(TmdbId::new(7).expect("id"), airing())).expect("set");
        store
    }

    /// A row of The Wire as scanned with `subscribed_airing`.
    fn wire_row(name: &str, files: usize, to_add: usize, listed: Vec<ListedFile>) -> ScannedFolder {
        let wire = summary(7, "The Wire", "2002-06-02");
        matched_row(wire, Some(airing()), name, files, to_add, listed)
    }

    #[test]
    fn two_folders_of_a_subscribed_show_count_an_episode_once() {
        let new = || holding(0, &["S01E03.mkv"]);
        let extra = || vec![entry("S01E03.mkv", FileIssue::Extra, &[(1, 3)])];
        let two = folders([("The Wire (2002)", new()), ("the_wire_2002", new())]);
        let mut three = two.clone();
        three.rows.push(("the_wire_(2002)".into(), new()));
        let first = wire_row("The Wire (2002)", 1, 1, vec![]);
        let last = wire_row("the_wire_2002", 1, 0, extra());
        let middle = wire_row("the_wire_(2002)", 1, 0, extra());
        for (folders, expected) in [
            (two, vec![first.clone(), last.clone()]),
            (three, vec![first, middle, last]),
        ] {
            let got = scan(&metadata(), &subscribed_airing(), &folders, &admin());
            assert_eq!(got, Ok(expected));
        }
    }

    #[test]
    fn a_second_folder_still_counts_what_only_it_holds() {
        let store = subscribed_airing();
        store.rows.lock().expect("lock").get_mut(&7).expect("row").1[1].1 = false;
        let folders = folders([
            ("The Wire (2002)", holding(0, &["S01E03.mkv"])),
            ("the_wire_2002", holding(0, &["S01E02.mkv", "S01E03.mkv"])),
        ]);
        let extra = entry("S01E03.mkv", FileIssue::Extra, &[(1, 3)]);
        let expected = vec![
            wire_row("The Wire (2002)", 1, 1, vec![]),
            wire_row("the_wire_2002", 2, 1, vec![extra]),
        ];
        let got = scan(&metadata(), &store, &folders, &admin());
        assert_eq!(got, Ok(expected));
    }

    #[test]
    fn the_recorded_file_wins_across_folders() {
        let folders = folders([
            ("The Wire (2002)", holding(0, &["a S01E01.mkv"])),
            ("the_wire_2002", holding(0, &["b S01E01.mkv"])),
        ]);
        let extra = entry("a S01E01.mkv", FileIssue::Extra, &[(1, 1)]);
        let expected = vec![
            wire_row("The Wire (2002)", 1, 0, vec![extra]),
            wire_row("the_wire_2002", 1, 0, vec![]),
        ];
        let got = scan(&metadata(), &subscribed_airing(), &folders, &admin());
        assert_eq!(got, Ok(expected));
    }

    #[test]
    fn a_metadata_or_store_error_stops_the_scan() {
        type Setup = fn(&mut FakeMetadata, &mut FakeStore);
        let named = "the_wire_2002";
        let rows: [(&str, u32, Error, Setup); 4] = [
            (named, 0, Error::Metadata, |m, _| m.fail = true),
            (named, 80, Error::Metadata, |m, _| m.fail_finds = vec![80]),
            (named, 0, Error::Metadata, |m, _| m.fail_ids = vec![7]),
            ("The Wire", 0, Error::Store, |_, s| s.fail = true),
        ];
        for (name, tvdb_id, error, setup) in rows {
            let (mut metadata, mut store) = (metadata(), FakeStore::default());
            setup(&mut metadata, &mut store);
            let folders = folders([(name, holding(tvdb_id, &[]))]);
            let got = scan(&metadata, &store, &folders, &admin());
            assert_eq!(got, Err(error.to_string()), "{name} {tvdb_id}");
        }
    }

    #[test]
    fn scan_sends_nothing_to_the_store() {
        let store = subscribed();
        let before = state(&store);
        let folders = folders([
            ("the_wire_2002", holding(0, &["S01E03.mkv"])),
            ("Fallout_2024", holding(0, &["S01E01.mkv"])),
        ]);
        scan(&metadata(), &store, &folders, &admin()).expect("scan");
        assert_eq!(log(&store), [""; 0]);
        assert_eq!(state(&store), before);
    }

    #[test]
    fn user_cannot_confirm() {
        for picked in [false, true] {
            let folders = folders([("the_wire_2002", holding(80, &["S01E01.mkv"]))]);
            let (metadata, store) = (metadata(), FakeStore::default());
            let scan = library_scan(&metadata, &store, &folders);
            let request = ConfirmFolder {
                picked,
                ..request("the_wire_2002", 1, 8, Some(true))
            };
            let got = block_on(scan.confirm(&alice(), &request));
            assert!(matches!(got, Err(Error::Forbidden)), "{picked} {got:?}");
            assert_eq!(folders.calls.load(Ordering::SeqCst), 0, "{picked}");
            assert_eq!(asked(&metadata), []);
            assert_eq!(*metadata.finds.lock().expect("lock"), []);
            assert_eq!(*metadata.calls.lock().expect("lock"), []);
            assert_eq!(log(&store), [""; 0]);
        }
    }

    #[test]
    fn folder_name_that_is_not_one_component_reads_no_folder() {
        for picked in [false, true] {
            for name in ["", "..", ".", "../x", "a/b", "/abs", "a/", "./a"] {
                let folders = folders([(name, holding(80, &["S01E01.mkv"]))]);
                let request = ConfirmFolder {
                    picked,
                    ..request(name, 1, 8, Some(false))
                };
                let got = confirm(&metadata(), &FakeStore::default(), &folders, &request);
                assert_eq!(folders.calls.load(Ordering::SeqCst), 0, "{name} {picked}");
                assert_eq!(got, refused(ScanRefusal::FolderMissing), "{name} {picked}");
            }
        }
    }

    #[test]
    fn a_dot_named_folder_can_be_confirmed() {
        let hack = summary(9, ".hack//SIGN", "2002-04-04");
        let metadata = FakeMetadata {
            results: vec![hack.clone()],
            shows: Arc::new(Mutex::new(vec![show(hack, &[(1, 1, 3)])])),
            ..FakeMetadata::default()
        };
        let folders = folders([(".hack_sign_2002", holding(0, &["S01E01.mkv"]))]);
        let store = FakeStore::default();
        let request = request(".hack_sign_2002", 1, 9, Some(false));
        confirm(&metadata, &store, &folders, &request).expect("confirm");
        let path = "/data/tv/.hack_sign_2002/S01E01.mkv".to_owned();
        assert_eq!(paths(&store), [(1, 1, path)]);
    }

    #[test]
    fn confirm_saves_the_files_listed_now() {
        let files = ["S01E01.mkv", "S01E02.mkv", "show.nfo"];
        for files_seen in [1, 2] {
            let folders = folders([("the_wire_2002", holding(0, &files))]);
            let store = FakeStore::default();
            let request = request("the_wire_2002", files_seen, 7, Some(false));
            let got = confirm(&metadata(), &store, &folders, &request);
            let wanted = WantedEpisodes::Everything;
            assert_eq!(got, Ok(SavedShow { added: 2, wanted }), "{files_seen}");
            let path = |number| format!("/data/tv/the_wire_2002/S01E0{number}.mkv");
            assert_eq!(paths(&store), [(1, 1, path(1)), (1, 2, path(2))]);
        }
    }

    #[test]
    fn fewer_files_than_shown_saves_nothing() {
        for picked in [false, true] {
            let files = ["S01E01.mkv", "S01E02.mkv", "show.nfo", "poster.jpg"];
            let folders = folders([("the_wire_2002", holding(80, &files))]);
            let (metadata, store) = (metadata(), FakeStore::default());
            let request = ConfirmFolder {
                picked,
                ..request("the_wire_2002", 3, 8, Some(false))
            };
            let got = confirm(&metadata, &store, &folders, &request);
            assert_eq!(got, refused(ScanRefusal::FewerFiles), "{picked}");
            assert_eq!(log(&store), [""; 0]);
            assert_eq!(asked(&metadata), []);
            assert_eq!(*metadata.finds.lock().expect("lock"), []);
            assert_eq!(*metadata.calls.lock().expect("lock"), []);
            let request = ConfirmFolder {
                files_seen: 2,
                ..request
            };
            let got = confirm(&metadata, &store, &folders, &request);
            assert_eq!(got.map(|saved| saved.added), Ok(2), "{picked}");
        }
    }

    #[test]
    fn another_match_than_the_one_shown_saves_nothing() {
        for (name, tvdb_id) in [("the_wire_2002", 80), ("Nothing_1999", 0)] {
            let folders = folders([(name, holding(tvdb_id, &["S01E01.mkv"]))]);
            let store = FakeStore::default();
            let request = request(name, 1, 7, Some(false));
            let got = confirm(&metadata(), &store, &folders, &request);
            assert_eq!(got, refused(ScanRefusal::MatchChanged), "{name}");
            assert_eq!(log(&store), [""; 0], "{name}");
            assert_eq!(state(&store), state(&FakeStore::default()), "{name}");
        }
    }

    #[test]
    fn a_picked_show_is_saved_whatever_the_folder_matches() {
        for (name, records, picked) in [
            ("Nothing_1999", &[][..], 7),
            ("the_wire_2002", &[], 8),
            ("fallout_2024", &[(7, "fallout_2024")], 8),
        ] {
            let folders = folders([(name, holding(0, &["S01E01.mkv"]))]);
            let (metadata, store) = (metadata(), recorded(records));
            let request = ConfirmFolder {
                picked: true,
                ..request(name, 1, picked, Some(false))
            };
            let got = confirm(&metadata, &store, &folders, &request);
            assert_eq!(got.map(|saved| saved.added), Ok(1), "{name}");
            assert_eq!(asked(&metadata), [], "{name}");
            assert_eq!(*metadata.finds.lock().expect("lock"), [], "{name}");
            let pilot = (picked, SeasonNumber::new(1), EpisodeNumber::new(1));
            let path = format!("/data/tv/{name}/S01E01.mkv");
            let paths = store.paths.lock().expect("lock");
            assert_eq!(paths.get(&pilot), Some(&path), "{name}");
        }
    }

    #[test]
    fn a_picked_show_that_tmdb_lacks_saves_nothing() {
        let folders = folders([("the_wire_2002", holding(0, &["S01E01.mkv"]))]);
        let store = FakeStore::default();
        let request = ConfirmFolder {
            picked: true,
            ..request("the_wire_2002", 1, 999, Some(false))
        };
        let got = confirm(&metadata(), &store, &folders, &request);
        assert_eq!(got, Err(Error::UnknownShow.to_string()));
        assert_eq!(log(&store), [""; 0]);
        assert_eq!(state(&store), state(&FakeStore::default()));
    }

    #[test]
    fn new_episodes_only_uses_todays_date() {
        let folders = folders([("the_wire_2002", holding(0, &[]))]);
        let today = WantedEpisodes::AiringFrom(AirDate::parse("2024-06-15").expect("date"));
        for (only, wanted) in [(true, today), (false, WantedEpisodes::Everything)] {
            set_clock(1_718_452_800);
            let store = FakeStore::default();
            let request = request("the_wire_2002", 0, 7, Some(only));
            let got = confirm(&metadata(), &store, &folders, &request);
            assert_eq!(got, Ok(SavedShow { added: 0, wanted }), "{only}");
            let id = TmdbId::new(7).expect("id");
            let stored = block_on(store.wanted_episodes(id)).expect("wanted");
            assert_eq!(stored, Some(wanted), "{only}");
        }
        set_clock(i64::MAX);
        let store = FakeStore::default();
        let only = request("the_wire_2002", 0, 7, Some(true));
        let got = confirm(&metadata(), &store, &folders, &only);
        assert_eq!(got, Err(Error::Clock.to_string()));
        assert_eq!(log(&store), [""; 0]);
        let every = request("the_wire_2002", 0, 7, Some(false));
        confirm(&metadata(), &store, &folders, &every).expect("no date needed");
    }

    #[test]
    fn a_special_is_not_saved() {
        for picked in [false, true] {
            let folders = folders([("the_wire_2002", holding(0, &["S00E01.mkv", "S01E01.mkv"]))]);
            let store = FakeStore::default();
            let request = ConfirmFolder {
                picked,
                ..request("the_wire_2002", 2, 7, Some(false))
            };
            let got = confirm(&metadata(), &store, &folders, &request);
            let rows = store.rows.lock().expect("lock");
            assert!(
                rows[&7].1.iter().all(|(e, _)| e.season.get() != 0),
                "{picked}"
            );
            assert_eq!(got.map(|saved| saved.added), Ok(1), "{picked}");
        }
    }

    #[test]
    fn a_subscribed_show_keeps_its_choice_and_paths() {
        let files = ["a S01E01.mkv", "b S01E01.mkv", "S01E02.mkv", "S01E03.mkv"];
        let folders = folders([("the_wire_2002", holding(0, &files))]);
        let path = |file| format!("/data/tv/the_wire_2002/{file}");
        let kept = [(1, 1, path("b S01E01.mkv")), (1, 3, path("S01E03.mkv"))];
        let wanted = airing();
        let choices = [None, Some(false), Some(true)];
        for (picked, only) in [false, true]
            .into_iter()
            .flat_map(|picked| choices.map(|only| (picked, only)))
        {
            let store = subscribed_airing();
            let request = ConfirmFolder {
                picked,
                ..request("the_wire_2002", 4, 7, only)
            };
            for added in [1, 0] {
                let got = confirm(&metadata(), &store, &folders, &request);
                assert_eq!(got, Ok(SavedShow { added, wanted }), "{picked} {only:?}");
                assert_eq!(paths(&store), kept, "{picked} {only:?}");
                let stored = block_on(store.wanted_episodes(request.show)).expect("wanted");
                assert_eq!(stored, Some(wanted), "{picked} {only:?}");
            }
        }
    }

    #[test]
    fn a_save_keeps_the_episode_of_a_recorded_file() {
        for picked in [false, true] {
            let folders = folders([("the_wire_2002", holding(0, &["S01E03.mkv"]))]);
            let store = subscribed();
            let second = (7, SeasonNumber::new(1), EpisodeNumber::new(2));
            let path = "/data/tv/the_wire_2002/S01E03.mkv".to_owned();
            store.paths.lock().expect("lock").insert(second, path);
            let before = paths(&store);
            let request = ConfirmFolder {
                picked,
                ..request("the_wire_2002", 1, 7, None)
            };
            let got = confirm(&metadata(), &store, &folders, &request);
            assert_eq!(got.map(|saved| saved.added), Ok(0), "{picked}");
            assert_eq!(paths(&store), before, "{picked}");
        }
    }

    #[test]
    fn a_show_no_longer_subscribed_is_refused_without_a_choice() {
        for picked in [false, true] {
            let folders = folders([("the_wire_2002", holding(0, &["S01E01.mkv"]))]);
            let store = FakeStore::default();
            let request = ConfirmFolder {
                picked,
                ..request("the_wire_2002", 1, 7, None)
            };
            let got = confirm(&metadata(), &store, &folders, &request);
            assert_eq!(got, refused(ScanRefusal::NotSubscribed), "{picked}");
            assert_eq!(state(&store), state(&FakeStore::default()));
        }
    }

    #[test]
    fn confirm_passes_errors_on() {
        type Setup = fn(&mut FakeMetadata, &mut FakeStore);
        let fine: Setup = |_, _| {};
        let read = |refusal| (Err(refusal), fine, Error::ScanRefused(refusal));
        let rows: [(Answer, Setup, Error); 6] = [
            read(ScanRefusal::LibraryMissing),
            read(ScanRefusal::LibraryUnreadable),
            read(ScanRefusal::FolderMissing),
            read(ScanRefusal::FolderUnreadable),
            (holding(0, &[]), |m, _| m.fail = true, Error::Metadata),
            (holding(0, &[]), |_, s| s.fail = true, Error::Store),
        ];
        let both = rows.iter().flat_map(|row| [(false, row), (true, row)]);
        for (picked, (answer, setup, error)) in both {
            let (mut metadata, mut store) = (metadata(), FakeStore::default());
            setup(&mut metadata, &mut store);
            let folders = folders([("the_wire_2002", answer.clone())]);
            let request = ConfirmFolder {
                picked,
                ..request("the_wire_2002", 0, 7, Some(false))
            };
            let got = confirm(&metadata, &store, &folders, &request);
            assert_eq!(got, Err(error.to_string()), "{picked}");
            assert_eq!(
                state(&store),
                state(&FakeStore::default()),
                "{picked} {error}"
            );
        }
    }

    #[test]
    fn a_preview_gives_the_rows_of_a_scan_and_writes_nothing() {
        let wire = folders([
            ("The Wire (2002)", holding(0, &["S01E03.mkv"])),
            ("the_wire_2002", holding(0, &["S01E02.mkv", "S01E03.mkv"])),
        ]);
        let extra = vec![entry("S01E03.mkv", FileIssue::Extra, &[(1, 3)])];
        let wire_rows = vec![
            wire_row("The Wire (2002)", 1, 1, vec![]),
            wire_row("the_wire_2002", 2, 0, extra),
        ];
        let fallout = folders([
            ("Fallout (2024)", holding(0, &["S01E01.mkv"])),
            ("fallout_2024", holding(0, &["S01E01.mkv"])),
        ]);
        let fallout_rows = vec![
            fallout_row("Fallout (2024)", 1, 1, vec![]),
            fallout_row("fallout_2024", 1, 0, pilot_is_extra()),
        ];
        let wire_seen = [("The Wire (2002)", 1), ("the_wire_2002", 2)];
        let fallout_seen = [("Fallout (2024)", 1), ("fallout_2024", 1)];
        for (folders, store, show, seen, expected) in [
            (wire, subscribed_airing(), 7, wire_seen, wire_rows),
            (fallout, FakeStore::default(), 8, fallout_seen, fallout_rows),
        ] {
            let before = state(&store);
            let got = preview(&metadata(), &store, &folders, show, &seen);
            assert_eq!(got, Ok(expected.clone()), "{show}");
            assert_eq!(log(&store), [""; 0], "{show}");
            assert_eq!(state(&store), before, "{show}");
            let got = scan(&metadata(), &store, &folders, &admin());
            assert_eq!(got, Ok(expected), "{show}");
        }
    }

    #[test]
    fn a_preview_takes_a_folder_that_the_scan_matches_to_nothing_or_to_another_show() {
        for name in ["Nothing_1999", "fallout_2024", ".hack_sign_2002"] {
            for files_seen in [1, 2] {
                let folders = folders([(name, holding(0, &["S01E01.mkv", "S01E02.mkv"]))]);
                let metadata = metadata();
                let store = FakeStore::default();
                let got = preview(&metadata, &store, &folders, 7, &[(name, files_seen)]);
                let got = got.map(outcomes);
                assert_eq!(got, Ok(row(name, 2, Ok(7))), "{name} {files_seen}");
                assert_eq!(asked(&metadata), [], "{name}");
                assert_eq!(*metadata.finds.lock().expect("lock"), [], "{name}");
            }
        }
    }

    #[test]
    fn a_preview_compares_no_title_with_a_special() {
        let file = "S01E02 - Pilot.mkv";
        let folders = folders([("a", holding(0, &[file]))]);
        let show = titled_show(&[(0, 1, "Pilot"), (1, 1, "Pilot")]);
        let metadata = FakeMetadata {
            shows: Arc::new(Mutex::new(vec![show])),
            ..FakeMetadata::default()
        };
        let got = preview(&metadata, &FakeStore::default(), &folders, 1, &[("a", 1)]);
        let outcome = got.expect("preview").remove(0).outcome;
        let FolderOutcome::Matched { suggested, .. } = outcome else {
            unreachable!("a preview matches every folder");
        };
        assert_eq!(suggested, [suggestion(file, (1, 2), false, (1, 1))]);
    }

    #[test]
    fn a_folder_that_cannot_be_previewed_is_named() {
        for (bad, files_seen, refusal, reads) in [
            ("gone", 0, ScanRefusal::FolderMissing, 2),
            ("locked", 0, ScanRefusal::FolderUnreadable, 2),
            ("short", 3, ScanRefusal::FewerFiles, 2),
            ("../x", 0, ScanRefusal::FolderMissing, 1),
        ] {
            let folders = folders([
                ("good", holding(0, &[])),
                ("locked", Err(ScanRefusal::FolderUnreadable)),
                ("short", holding(0, &["S01E01.mkv", "S01E02.mkv"])),
                ("../x", holding(0, &[])),
            ]);
            let metadata = metadata();
            let seen = [("good", 0), (bad, files_seen)];
            let got = preview(&metadata, &FakeStore::default(), &folders, 7, &seen);
            let folder = bad.to_owned();
            let error = Error::FolderRefused { folder, refusal };
            assert_eq!(got, Err(format!("{error:?}")), "{bad}");
            assert_eq!(folders.calls.load(Ordering::SeqCst), reads, "{bad}");
            assert_eq!(*metadata.calls.lock().expect("lock"), [], "{bad}");
        }
    }

    #[test]
    fn a_preview_passes_other_errors_on() {
        type Setup = fn(&mut FakeMetadata, &mut FakeStore);
        let fine: Setup = |_, _| {};
        let read = |refusal| (Err(refusal), fine, 7, Error::ScanRefused(refusal));
        let rows: [(Answer, Setup, u32, Error); 5] = [
            read(ScanRefusal::LibraryMissing),
            read(ScanRefusal::LibraryUnreadable),
            (holding(0, &[]), |m, _| m.fail = true, 7, Error::Metadata),
            (holding(0, &[]), |_, s| s.fail = true, 7, Error::Store),
            (holding(0, &[]), fine, 999, Error::UnknownShow),
        ];
        for (answer, setup, show, error) in rows {
            let (mut metadata, mut store) = (metadata(), FakeStore::default());
            setup(&mut metadata, &mut store);
            let folders = folders([("a", holding(0, &[])), ("b", answer)]);
            let got = preview(&metadata, &store, &folders, show, &[("a", 0), ("b", 0)]);
            assert_eq!(got, Err(format!("{error:?}")));
        }
    }

    #[test]
    fn user_cannot_preview() {
        let folders = folders([("the_wire_2002", holding(0, &[]))]);
        let metadata = metadata();
        let scan = library_scan(&metadata, &FakeStore::default(), &folders);
        let show = TmdbId::new(7).expect("id");
        let got = block_on(scan.preview(&alice(), show, &[("the_wire_2002", 0)]));
        assert!(matches!(got, Err(Error::Forbidden)), "{got:?}");
        assert_eq!(folders.calls.load(Ordering::SeqCst), 0);
        assert_eq!(*metadata.calls.lock().expect("lock"), []);
    }
}
