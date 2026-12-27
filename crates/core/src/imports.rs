use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::Error;
use crate::movies::Movie;
use crate::music::Album;
use crate::releases::{InfoHash, TorrentClient};
use crate::shows::{Episode, SearchOutcome, ShowStore, ShowSummary};

/// The most characters of an import failure the store keeps.
pub(crate) const IMPORT_ERROR_MAX_CHARS: usize = 200;

const ALBUM_NAME_MAX_BYTES: usize = 120;

/// A file of a completed download: `name` is relative to the download's save path, `path` is where
/// this process reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadedFile {
    pub name: PathBuf,
    pub path: PathBuf,
    pub size: u64,
}

/// Where a file goes in the Library: sanitised folder and file name components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryPath(Vec<String>);

impl LibraryPath {
    #[must_use]
    pub fn episode(show: &ShowSummary, episode: &Episode) -> Self {
        let mut title = sanitise(&show.title);
        if title.is_empty() {
            title = format!("TMDB {}", show.id.get());
        }
        let folder = match show.first_air_date {
            Some(date) => format!("{title} ({})", date.year()),
            None => title.clone(),
        };
        let mut file = format!(
            "{title} - S{:02}E{:02}",
            episode.season.get(),
            episode.number.get()
        );
        let episode_title = sanitise(&episode.title);
        if !episode_title.is_empty() {
            file = format!("{file} - {episode_title}");
        }
        Self(vec![
            folder,
            format!("Season {:02}", episode.season.get()),
            file,
        ])
    }

    #[must_use]
    pub fn movie(movie: &Movie) -> Self {
        let mut title = sanitise(&movie.summary.title);
        if title.is_empty() {
            title = format!("TMDB {}", movie.summary.id.get());
        }
        let name = match movie.year() {
            Some(year) => format!("{title} ({year})"),
            None => title,
        };
        Self(vec![name.clone(), name])
    }

    /// A file of `album` by the Artist named `artist`: `<Artist>/<Title> (<Year>)/<stem>.<ext>`. The
    /// folders fall back to `Unknown Artist` and `MusicBrainz <id>` when a name sanitises to
    /// nothing. `stem` and `ext` are used as given: the stem comes from [`track_stems`], or is `cover`.
    #[must_use]
    pub fn album_file(artist: &str, album: &Album, stem: &str, ext: &str) -> Self {
        let mut artist_name = album_name(artist);
        if artist_name.is_empty() {
            "Unknown Artist".clone_into(&mut artist_name);
        }
        let mut title = album_name(&album.title);
        if title.is_empty() {
            title = format!("MusicBrainz {}", album.id.as_str());
        }
        let folder = match album.year {
            Some(year) => format!("{title} ({year})"),
            None => title,
        };
        Self(vec![artist_name, folder, format!("{stem}.{ext}")])
    }

    #[must_use]
    pub(crate) fn with_extension(&self, ext: &'static str) -> Self {
        let mut components = self.0.clone();
        if let Some(last) = components.last_mut() {
            last.push('.');
            last.push_str(ext);
        }
        Self(components)
    }

    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }
}

/// Port to the Library on disk.
pub trait Library: Send + Sync + 'static {
    /// Copies `source` to `destination`, creating folders. An existing file there is replaced
    /// whole, and a failed copy leaves no partial file.
    ///
    /// # Errors
    /// Returns [`Error::Library`] with a message that names no path.
    fn copy(
        &self,
        source: &Path,
        destination: &LibraryPath,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// What a track's embedded tags say; each field is `None` when absent, blank or zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackTags {
    pub title: Option<String>,
    pub track: Option<u32>,
    pub disc: Option<u32>,
}

/// Port to the tags embedded in a downloaded audio file.
pub trait TagReader: Send + Sync + 'static {
    /// Reads `file`'s tags. A file whose tags cannot be parsed reads as having none.
    ///
    /// # Errors
    /// Returns [`Error::Library`], with a message that names no path, if `file` is not a regular file or cannot be opened.
    fn tags(&self, file: &Path) -> impl Future<Output = Result<TrackTags, Error>> + Send;
}

/// Why a completed download could not be imported; its text is what the store keeps.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ImportError {
    #[error("the torrent client did not list the download's files")]
    Files,
    #[error("the download has no video file")]
    NoVideo,
    #[error("the download has no audio file")]
    NoAudio,
    #[error("MusicBrainz did not list the Album's track counts")]
    TrackCounts,
    #[error("could not read the track tags: {0}")]
    Tags(String),
    #[error("could not copy into the Library: {0}")]
    Copy(String),
}

impl ImportError {
    /// The text the store keeps, capped at `IMPORT_ERROR_MAX_CHARS` characters.
    pub(crate) fn stored(&self) -> String {
        self.to_string()
            .chars()
            .take(IMPORT_ERROR_MAX_CHARS)
            .collect()
    }
}

/// A Library error's own message, which names no path; any other error keeps its text.
pub(crate) fn library_message(error: Error) -> String {
    match error {
        Error::Library(message) => message,
        other => other.to_string(),
    }
}

struct Candidate {
    show: ShowSummary,
    episode: Episode,
    hash: InfoHash,
}

/// Copies the main video of each completed Episode download into the Library.
#[derive(Debug)]
pub struct EpisodeImports<S, C, L> {
    store: S,
    client: C,
    library: L,
}

impl<S: ShowStore, C: TorrentClient, L: Library> EpisodeImports<S, C, L> {
    #[must_use]
    pub fn new(store: S, client: C, library: L) -> Self {
        Self {
            store,
            client,
            library,
        }
    }

    /// One pass over the Episodes with a sent download, Wanted or Left out. An import that fails
    /// keeps the Episode claimed with its error, and the next pass tries it again.
    ///
    /// # Errors
    /// Returns an error if the store or the torrent client's progress call fails.
    pub async fn run(&self) -> Result<(), Error> {
        let candidates = self.candidates().await?;
        if candidates.is_empty() {
            return Ok(());
        }
        let hashes: Vec<_> = candidates.iter().map(|c| c.hash.clone()).collect();
        let progress = self.client.progress(&hashes).await?;
        for candidate in &candidates {
            if !completed(&progress, &candidate.hash) {
                continue;
            }
            let (id, season, number) = (
                candidate.show.id,
                candidate.episode.season,
                candidate.episode.number,
            );
            let destination = LibraryPath::episode(&candidate.show, &candidate.episode);
            match import_download(&self.client, &self.library, &candidate.hash, &destination).await
            {
                Ok(()) => {
                    self.store
                        .mark_imported(id, season, number, &candidate.hash)
                        .await?;
                }
                Err(stored) => {
                    self.store
                        .record_import_failure(id, season, number, &candidate.hash, &stored)
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn candidates(&self) -> Result<Vec<Candidate>, Error> {
        let mut candidates = Vec::new();
        for show in self.store.list_shows().await? {
            let Some(episodes) = self.store.show_episodes(show.id).await? else {
                continue;
            };
            let searches = self.store.searches(show.id).await?;
            for (episode, _) in episodes.into_iter().filter(|(_, in_library)| !in_library) {
                let sent = searches
                    .iter()
                    .find_map(|(season, number, last)| match &last.outcome {
                        SearchOutcome::Sent(hash)
                            if (*season, *number) == (episode.season, episode.number) =>
                        {
                            Some(hash.clone())
                        }
                        _ => None,
                    });
                if let Some(hash) = sent {
                    candidates.push(Candidate {
                        show: show.clone(),
                        episode,
                        hash,
                    });
                }
            }
        }
        Ok(candidates)
    }
}

/// Whether the client reports `hash` at 100 %.
pub(crate) fn completed(progress: &[(InfoHash, u8)], hash: &InfoHash) -> bool {
    progress
        .iter()
        .any(|(known, percent)| known == hash && *percent == 100)
}

/// Copies the main video of the download `hash` to `destination` plus its extension. On failure,
/// returns the text the store keeps, capped at `IMPORT_ERROR_MAX_CHARS` characters.
pub(crate) async fn import_download(
    client: &impl TorrentClient,
    library: &impl Library,
    hash: &InfoHash,
    destination: &LibraryPath,
) -> Result<(), String> {
    let copy = async {
        let files = client.files(hash).await.map_err(|_| ImportError::Files)?;
        let (file, ext) = main_video(&files).ok_or(ImportError::NoVideo)?;
        library
            .copy(&file.path, &destination.with_extension(ext))
            .await
            .map_err(|error| ImportError::Copy(library_message(error)))
    };
    copy.await.map_err(|error| error.stored())
}

pub(crate) const VIDEO_EXTENSIONS: [&str; 7] = ["mkv", "mp4", "avi", "m4v", "mov", "ts", "wmv"];

/// The largest non-sample video file of a download, with its whitelisted lowercase extension.
#[must_use]
pub fn main_video(files: &[DownloadedFile]) -> Option<(&DownloadedFile, &'static str)> {
    let mut best: Option<(&DownloadedFile, &'static str)> = None;
    for file in files {
        let Some(ext) = known_extension(&file.path, &VIDEO_EXTENSIONS) else {
            continue;
        };
        if is_sample(&file.name) {
            continue;
        }
        if best.is_none_or(|(chosen, _)| file.size > chosen.size) {
            best = Some((file, ext));
        }
    }
    best
}

const AUDIO_EXTENSIONS: [&str; 5] = ["flac", "mp3", "m4a", "ogg", "opus"];

/// The audio files of a download in its most common format, sorted by name, each with its
/// whitelisted lowercase extension. A tie between formats goes to the earlier whitelist entry.
#[must_use]
pub fn album_tracks(files: &[DownloadedFile]) -> Vec<(&DownloadedFile, &'static str)> {
    let audio: Vec<_> = files
        .iter()
        .filter(|file| {
            !file
                .name
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"._"))
        })
        .filter_map(|file| Some((file, known_extension(&file.path, &AUDIO_EXTENSIONS)?)))
        .collect();
    let count = |format: &str| audio.iter().filter(|(_, ext)| *ext == format).count();
    let Some(format) = AUDIO_EXTENSIONS
        .into_iter()
        .rev()
        .max_by_key(|format| count(format))
    else {
        return Vec::new();
    };
    let mut tracks: Vec<_> = audio
        .into_iter()
        .filter(|(_, ext)| *ext == format)
        .collect();
    tracks.sort_by_key(|(file, _)| &file.name);
    tracks
}

const COVER_STEMS: [&str; 3] = ["cover", "folder", "front"];
const COVER_EXTENSIONS: [&str; 3] = ["jpg", "jpeg", "png"];

/// The cover image of a download, with `"jpg"` or `"png"` as its extension. A file named
/// `cover`, `folder` or `front` wins in that order, then the shallowest, then JPEG over PNG, then path order.
#[must_use]
pub fn cover_art(files: &[DownloadedFile]) -> Option<(&DownloadedFile, &'static str)> {
    files
        .iter()
        .filter_map(|file| {
            let ext = known_extension(&file.path, &COVER_EXTENSIONS)?;
            let stem = file.name.file_stem()?.to_str()?;
            let rank = COVER_STEMS
                .iter()
                .position(|known| known.eq_ignore_ascii_case(stem))?;
            Some((file, if ext == "png" { "png" } else { "jpg" }, rank))
        })
        .min_by_key(|(file, ext, rank)| {
            (
                *rank,
                file.name.components().count(),
                *ext == "png",
                &file.name,
            )
        })
        .map(|(file, ext, _)| (file, ext))
}

pub(crate) fn known_extension(path: &Path, known: &[&'static str]) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    known
        .iter()
        .copied()
        .find(|known| known.eq_ignore_ascii_case(ext))
}

pub(crate) fn is_sample(path: &Path) -> bool {
    let in_sample_dir = path.parent().is_some_and(|dir| {
        dir.components().any(|part| {
            part.as_os_str().to_str().is_some_and(|name| {
                name.eq_ignore_ascii_case("sample") || name.eq_ignore_ascii_case("samples")
            })
        })
    });
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let mut tokens = stem
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty());
    let first = tokens.next();
    let last = tokens.next_back().or(first);
    in_sample_dir
        || [first, last]
            .into_iter()
            .flatten()
            .any(|token| token.eq_ignore_ascii_case("sample"))
}

/// One file stem per track of an Album, in input order. A track is named `NN - Title`, or `NN`
/// when its title is empty; the title is the tag, else the file's own stem.
///
/// The number is the tag's when every track has one and no two share a disc and number. It
/// counts across discs in (disc, track) order when the tags span several discs, and follows the
/// download's path order when a number is missing or repeated.
#[must_use]
pub fn track_stems(tracks: &[(&DownloadedFile, TrackTags)]) -> Vec<String> {
    tracks
        .iter()
        .zip(track_numbers(tracks))
        .map(|((file, tags), number)| {
            let raw: Cow<'_, str> = tags.title.as_deref().map_or_else(
                || file.name.file_stem().unwrap_or_default().to_string_lossy(),
                Cow::Borrowed,
            );
            let title = album_name(&raw);
            if title.is_empty() {
                format!("{number:02}")
            } else {
                format!("{number:02} - {title}")
            }
        })
        .collect()
}

fn track_numbers(tracks: &[(&DownloadedFile, TrackTags)]) -> Vec<u32> {
    let keys: Option<Vec<(u32, u32)>> = tracks
        .iter()
        .map(|(_, tags)| tags.track.map(|track| (tags.disc.unwrap_or(1), track)))
        .collect();
    let order: Vec<usize> = match keys {
        Some(keys) if distinct(&keys) => {
            if !spans_discs(&keys) {
                return keys.into_iter().map(|(_, track)| track).collect();
            }
            indices_in_order(keys)
        }
        _ => indices_in_order(tracks.iter().map(|(file, _)| &file.name)),
    };
    let mut numbered: Vec<_> = order.into_iter().zip(1u32..).collect();
    numbered.sort_unstable();
    numbered.into_iter().map(|(_, number)| number).collect()
}

fn distinct(keys: &[(u32, u32)]) -> bool {
    keys.iter().collect::<BTreeSet<_>>().len() == keys.len()
}

fn spans_discs(keys: &[(u32, u32)]) -> bool {
    keys.iter()
        .map(|&(disc, _)| disc)
        .collect::<BTreeSet<_>>()
        .len()
        > 1
}

/// The positions of `items`, from the smallest item to the largest.
fn indices_in_order<T: Ord>(items: impl IntoIterator<Item = T>) -> Vec<usize> {
    let mut order: Vec<_> = items.into_iter().zip(0usize..).collect();
    order.sort_unstable();
    order.into_iter().map(|(_, index)| index).collect()
}

/// A name for an Album's folder or track: sanitised, not hidden, and short.
// A leading dot hides the entry on samba; the cap keeps whole paths short for samba clients and Sonos.
// ponytail: fixed byte cap, make it configurable if a player needs less.
fn album_name(raw: &str) -> String {
    let clean = sanitise(raw);
    let visible = clean.trim_start_matches(['.', ' ']);
    let cut = &visible[..visible.floor_char_boundary(ALBUM_NAME_MAX_BYTES)];
    cut.trim_end_matches([' ', '.']).to_owned()
}

/// Sonarr's default replacement of characters a file name cannot hold.
fn sanitise(name: &str) -> String {
    let replaced = name.replace(": ", " - ");
    let cleaned: String = replaced
        .chars()
        .filter_map(|c| match c {
            ':' | '*' => Some('-'),
            '\\' | '/' => Some('+'),
            '?' => Some('!'),
            '<' | '>' | '|' | '"' => None,
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    cleaned
        .trim_start_matches(' ')
        .trim_end_matches([' ', '.'])
        .to_owned()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::block_on;
    use crate::fakes::{FakeClient, FakeLibrary, FakeStore, hash};
    use crate::movies::MovieSummary;
    use crate::music::{Album, MusicBrainzId};
    use crate::shows::{AirDate, EpisodeNumber, LastSearch, SeasonNumber, Show, TmdbId};

    fn show(title: &str, first_air_date: Option<&str>) -> ShowSummary {
        ShowSummary {
            id: TmdbId::new(7).expect("non-zero"),
            title: title.to_owned(),
            first_air_date: first_air_date.and_then(AirDate::parse),
            poster_url: None,
            origin_country: None,
        }
    }

    fn episode(season: u16, number: u16, title: &str) -> Episode {
        Episode {
            season: SeasonNumber::new(season),
            number: EpisodeNumber::new(number),
            title: title.to_owned(),
            air_date: None,
        }
    }

    fn path_of(show: &ShowSummary, episode: &Episode) -> String {
        LibraryPath::episode(show, episode)
            .components()
            .collect::<Vec<_>>()
            .join("/")
    }

    fn movie_path(title: &str, release: Option<&str>, dates: [Option<&str>; 2]) -> String {
        let [digital, physical] = dates.map(|d| d.and_then(AirDate::parse));
        let movie = Movie {
            summary: MovieSummary {
                id: TmdbId::new(11).expect("non-zero"),
                title: title.to_owned(),
                release_date: release.and_then(AirDate::parse),
                poster_url: None,
            },
            digital_release: digital,
            physical_release: physical,
        };
        LibraryPath::movie(&movie)
            .components()
            .collect::<Vec<_>>()
            .join("/")
    }

    fn file(name: &str, size: u64) -> DownloadedFile {
        DownloadedFile {
            name: PathBuf::from(name),
            path: Path::new("/downloads").join(name),
            size,
        }
    }

    #[test]
    fn episode_path_follows_sonarr_default() {
        let path = path_of(
            &show("Breaking Bad", Some("2008-01-20")),
            &episode(1, 1, "Pilot"),
        );
        assert_eq!(
            path,
            "Breaking Bad (2008)/Season 01/Breaking Bad - S01E01 - Pilot"
        );
    }

    #[test]
    fn show_without_first_air_date_has_no_year() {
        let path = path_of(&show("Show", None), &episode(1, 1, "Pilot"));
        assert_eq!(path, "Show/Season 01/Show - S01E01 - Pilot");
    }

    #[test]
    fn blank_episode_title_is_left_out() {
        let path = path_of(&show("Show", None), &episode(1, 5, "  "));
        assert_eq!(path, "Show/Season 01/Show - S01E05");
    }

    #[test]
    fn numbers_are_padded_to_two_digits_and_never_cut() {
        let path = path_of(&show("Show", None), &episode(10, 100, "X"));
        assert_eq!(path, "Show/Season 10/Show - S10E100 - X");
    }

    #[test]
    fn illegal_characters_are_replaced_like_sonarr() {
        let rows = [
            ("colon space", "A: B", "A - B"),
            ("colon", "A:B", "A-B"),
            ("slash", "A/B", "A+B"),
            ("backslash", "A\\B", "A+B"),
            ("question mark", "A?", "A!"),
            ("asterisk", "A*B", "A-B"),
            ("removed", "A<B>C|D\"E", "ABCDE"),
            ("control", "A\u{7}B", "AB"),
            ("trailing dots and spaces", " A B. . ", "A B"),
        ];
        for (rule, raw, clean) in rows {
            let show = show(raw, None);
            let episode = episode(1, 1, raw);
            let path = path_of(&show, &episode);
            assert_eq!(
                path,
                format!("{clean}/Season 01/{clean} - S01E01 - {clean}"),
                "{rule}"
            );
        }
    }

    #[test]
    fn show_title_that_sanitises_to_nothing_falls_back_to_its_tmdb_id() {
        for raw in ["...", "<>"] {
            let path = path_of(&show(raw, None), &episode(1, 1, "Pilot"));
            assert_eq!(path, "TMDB 7/Season 01/TMDB 7 - S01E01 - Pilot", "{raw}");
        }
    }

    #[test]
    fn movie_path_follows_radarr_default() {
        let path = movie_path("Dune: Part Two", Some("2024-02-27"), [None, None]);
        assert_eq!(path, "Dune - Part Two (2024)/Dune - Part Two (2024)");
    }

    #[test]
    fn movie_without_tmdb_year_takes_the_earlier_release_year() {
        let dates = [Some("2021-06-01"), Some("2020-12-01")];
        assert_eq!(movie_path("X", None, dates), "X (2020)/X (2020)");
    }

    #[test]
    fn movie_without_any_year_has_no_year() {
        assert_eq!(movie_path("X", None, [None, None]), "X/X");
    }

    #[test]
    fn movie_title_that_sanitises_to_nothing_falls_back_to_its_tmdb_id() {
        assert_eq!(movie_path("...", None, [None, None]), "TMDB 11/TMDB 11");
    }

    #[test]
    fn whitelisted_extension_is_appended_lowercased() {
        let files = [file("X.MKV", 1)];
        let (_, ext) = main_video(&files).expect("a video");
        let path =
            LibraryPath::episode(&show("Show", None), &episode(1, 1, "Pilot")).with_extension(ext);
        assert_eq!(path.components().last(), Some("Show - S01E01 - Pilot.mkv"));
    }

    #[test]
    fn main_video_is_the_largest_video_file() {
        let files = [
            file("a.mkv", 2),
            file("b.mp4", 3),
            file("c.nfo", 9),
            file("d.srt", 1),
        ];
        let (chosen, ext) = main_video(&files).expect("a video");
        assert_eq!(chosen.name, PathBuf::from("b.mp4"));
        assert_eq!(ext, "mp4");
    }

    #[test]
    fn samples_are_never_the_main_video() {
        for sample in [
            "Sample/x.mkv",
            "samples/x.mkv",
            "x-sample.mkv",
            "sample-x.mkv",
        ] {
            let files = [file(sample, 100), file("real.mkv", 5)];
            let (chosen, _) = main_video(&files).expect("a video");
            assert_eq!(chosen.name, PathBuf::from("real.mkv"), "{sample}");
        }
        let files = [file("Free.Sampler.mkv", 100), file("real.mkv", 5)];
        let (chosen, _) = main_video(&files).expect("a video");
        assert_eq!(chosen.name, PathBuf::from("Free.Sampler.mkv"));
    }

    #[test]
    fn save_folder_named_samples_does_not_make_a_sample() {
        let files = [DownloadedFile {
            name: PathBuf::from("Show.S01E01/x.mkv"),
            path: PathBuf::from("/downloads/samples/Show.S01E01/x.mkv"),
            size: 5,
        }];
        let (chosen, _) = main_video(&files).expect("a video");
        assert_eq!(chosen.name, PathBuf::from("Show.S01E01/x.mkv"));
    }

    #[test]
    fn download_without_a_video_file_has_no_main_video() {
        let files = [file("a.nfo", 9), file("b.srt", 1)];
        assert_eq!(main_video(&files), None);
    }

    fn tracks(names: &[&str]) -> Vec<(String, &'static str)> {
        let files: Vec<_> = names.iter().map(|name| file(name, 1)).collect();
        album_tracks(&files)
            .into_iter()
            .map(|(chosen, ext)| (chosen.name.display().to_string(), ext))
            .collect()
    }

    #[test]
    fn album_tracks_keep_the_most_common_format_sorted_by_name() {
        let got = tracks(&[
            "CD2/01.flac",
            "x.mp3",
            "CD1/02.FLAC",
            "cover.jpg",
            "y.mp3",
            "info.nfo",
            "CD1/01.flac",
        ]);
        assert_eq!(
            got,
            [
                ("CD1/01.flac".to_owned(), "flac"),
                ("CD1/02.FLAC".to_owned(), "flac"),
                ("CD2/01.flac".to_owned(), "flac"),
            ]
        );
    }

    #[test]
    fn apple_double_files_are_not_tracks() {
        let got = tracks(&["01.mp3", "x/CD1/._01.flac", "._02.flac"]);
        assert_eq!(got, [("01.mp3".to_owned(), "mp3")]);
    }

    #[test]
    fn audio_format_ties_go_to_whitelist_order() {
        let table: [(&[&str], &[&str], &str); 8] = [
            (
                &["b.mp3", "a.flac", "d.mp3", "c.flac"],
                &["a.flac", "c.flac"],
                "flac",
            ),
            (&["a.mp3", "b.flac", "c.mp3"], &["a.mp3", "c.mp3"], "mp3"),
            (&["a.opus", "b.ogg"], &["b.ogg"], "ogg"),
            (&["x.m4a"], &["x.m4a"], "m4a"),
            (&["x.ogg"], &["x.ogg"], "ogg"),
            (&["x.opus"], &["x.opus"], "opus"),
            (&["x.mp3"], &["x.mp3"], "mp3"),
            (&["x.flac"], &["x.flac"], "flac"),
        ];
        for (input, names, ext) in table {
            let want: Vec<_> = names.iter().map(|n| ((*n).to_owned(), ext)).collect();
            assert_eq!(tracks(input), want, "{input:?}");
        }
    }

    #[test]
    fn download_without_audio_has_no_tracks() {
        assert_eq!(tracks(&["cover.jpg", "a.nfo", "a.flac.txt"]), []);
        assert_eq!(tracks(&[]), []);
    }

    #[test]
    fn cover_art_ranks_by_name_then_depth_then_format_then_path() {
        let table: [(&[&str], &str, &str); 10] = [
            (&["folder.jpg", "scans/cover.jpg"], "scans/cover.jpg", "jpg"),
            (&["folder.jpg", "cover.png"], "cover.png", "png"),
            (&["front.jpg", "folder.png"], "folder.png", "png"),
            (&["front.png"], "front.png", "png"),
            (&["scans/cover.jpg", "cover.png"], "cover.png", "png"),
            (&["a/cover.png", "b/cover.jpg"], "b/cover.jpg", "jpg"),
            (&["b/cover.jpg", "a/cover.jpg"], "a/cover.jpg", "jpg"),
            (&["Cover.JPEG"], "Cover.JPEG", "jpg"),
            (&["FOLDER.PNG"], "FOLDER.PNG", "png"),
            (
                &[
                    "backcover.jpg",
                    "coverart.png",
                    "cover.gif",
                    "cover/x.jpg",
                    "front.png",
                ],
                "front.png",
                "png",
            ),
        ];
        for (input, name, ext) in table {
            let files: Vec<_> = input.iter().map(|n| file(n, 1)).collect();
            let (chosen, got) = cover_art(&files).expect("a cover");
            assert_eq!(
                (chosen.name.clone(), got),
                (PathBuf::from(name), ext),
                "{input:?}"
            );
        }
    }

    #[test]
    fn download_without_cover_art_has_none() {
        let files: Vec<_> = [
            "backcover.jpg",
            "coverart.png",
            "cover.gif",
            "cover/x.jpg",
            "cover",
        ]
        .iter()
        .map(|n| file(n, 1))
        .collect();
        assert_eq!(cover_art(&files), None);
    }

    const ABBEY: &str = "a74b1b7f-71a5-4011-9441-d0b5e4122711";

    fn album(title: &str, year: Option<u16>) -> Album {
        Album {
            id: MusicBrainzId::parse(ABBEY).expect("valid id"),
            title: title.to_owned(),
            year,
        }
    }

    fn album_path(artist_name: &str, title: &str, year: Option<u16>) -> String {
        LibraryPath::album_file(artist_name, &album(title, year), "01 - Airbag", "flac")
            .components()
            .collect::<Vec<_>>()
            .join("/")
    }

    fn tags(title: Option<&str>, track: Option<u32>, disc: Option<u32>) -> TrackTags {
        TrackTags {
            title: title.map(str::to_owned),
            track,
            disc,
        }
    }

    fn stems(rows: &[(&str, TrackTags)]) -> Vec<String> {
        let files: Vec<_> = rows.iter().map(|(name, _)| file(name, 1)).collect();
        let tracks: Vec<_> = files
            .iter()
            .zip(rows)
            .map(|(file, (_, tags))| (file, tags.clone()))
            .collect();
        track_stems(&tracks)
    }

    #[test]
    fn album_path_is_artist_then_album_and_year_then_track() {
        assert_eq!(
            album_path("Radiohead", "OK Computer", Some(1997)),
            "Radiohead/OK Computer (1997)/01 - Airbag.flac"
        );
    }

    #[test]
    fn album_folder_names_are_sanitised_with_fallbacks() {
        let rows = [
            (
                "no year",
                "Radiohead",
                "OK Computer",
                None,
                "Radiohead/OK Computer",
            ),
            (
                "dots artist",
                "..",
                "X",
                Some(2000),
                "Unknown Artist/X (2000)",
            ),
            (
                "empty artist",
                "",
                "X",
                Some(2000),
                "Unknown Artist/X (2000)",
            ),
            (
                "empty title",
                "A",
                "<>",
                Some(2000),
                "A/MusicBrainz a74b1b7f-71a5-4011-9441-d0b5e4122711 (2000)",
            ),
            (
                "slash and colon",
                "A",
                "AC/DC: Live",
                Some(1992),
                "A/AC+DC - Live (1992)",
            ),
            (
                "hidden artist",
                ".hidden",
                "X",
                Some(2000),
                "hidden/X (2000)",
            ),
            (
                "leading dots title",
                "A",
                "...And Justice for All",
                Some(1988),
                "A/And Justice for All (1988)",
            ),
            ("dot then space", ". A", "X", Some(2000), "A/X (2000)"),
        ];
        for (row, artist_name, title, year, folder) in rows {
            assert_eq!(
                album_path(artist_name, title, year),
                format!("{folder}/01 - Airbag.flac"),
                "{row}"
            );
        }
    }

    #[test]
    fn long_names_are_cut_at_a_char_boundary() {
        let rows = [
            ("ascii", "a".repeat(300), "a".repeat(120)),
            (
                "trailing space",
                format!("{} {}", "a".repeat(119), "b".repeat(50)),
                "a".repeat(119),
            ),
            (
                "trailing dot",
                format!("{}.{}", "a".repeat(119), "b".repeat(50)),
                "a".repeat(119),
            ),
            ("two byte chars", "é".repeat(100), "é".repeat(60)),
            (
                "limit inside a char",
                format!("a{}", "é".repeat(100)),
                format!("a{}", "é".repeat(59)),
            ),
        ];
        for (row, raw, cut) in rows {
            assert_eq!(
                album_path(&raw, &raw, None),
                format!("{cut}/{cut}/01 - Airbag.flac"),
                "{row} folder"
            );
            assert_eq!(
                stems(&[("a.flac", tags(Some(&raw), Some(1), None))]),
                [format!("01 - {cut}")],
                "{row} track"
            );
        }
    }

    #[test]
    fn track_names_come_from_tags_then_file_stem_then_number() {
        let rows = [
            ("tag title", "x.flac", Some("Airbag"), 1, "01 - Airbag"),
            ("file stem", "a/03 Lucky.flac", None, 3, "03 - 03 Lucky"),
            ("nothing left", "x.flac", Some("<>"), 3, "03"),
            (
                "illegal characters",
                "x.flac",
                Some("A/B: C"),
                1,
                "01 - A+B - C",
            ),
            ("leading dot", "x.flac", Some(".Hidden"), 1, "01 - Hidden"),
            ("only dots", "x.flac", Some(".."), 2, "02"),
        ];
        for (row, name, title, track, stem) in rows {
            assert_eq!(
                stems(&[(name, tags(title, Some(track), None))]),
                [stem],
                "{row}"
            );
        }
    }

    #[test]
    fn unique_tag_numbers_are_kept_whatever_the_path_order() {
        let stems = stems(&[
            ("b.flac", tags(Some("B"), Some(3), None)),
            ("a.flac", tags(Some("A"), Some(5), None)),
        ]);
        assert_eq!(stems, ["03 - B", "05 - A"]);
    }

    #[test]
    fn missing_or_repeated_numbers_fall_back_to_path_order() {
        let rows = [
            (
                "no number",
                vec![
                    ("c.flac", tags(Some("C"), Some(1), None)),
                    ("a.flac", tags(Some("A"), Some(2), None)),
                    ("b.flac", tags(Some("B"), None, None)),
                ],
                ["03 - C", "01 - A", "02 - B"],
            ),
            (
                "repeated pair",
                vec![
                    ("c.flac", tags(Some("C"), Some(1), None)),
                    ("a.flac", tags(Some("A"), Some(2), None)),
                    ("b.flac", tags(Some("B"), Some(2), None)),
                ],
                ["03 - C", "01 - A", "02 - B"],
            ),
            (
                "repeated pair with a missing disc",
                vec![
                    ("c.flac", tags(Some("C"), Some(3), None)),
                    ("a.flac", tags(Some("A"), Some(1), Some(1))),
                    ("b.flac", tags(Some("B"), Some(3), Some(1))),
                ],
                ["03 - C", "01 - A", "02 - B"],
            ),
        ];
        for (row, input, expected) in rows {
            assert_eq!(stems(&input), expected, "{row}");
        }
    }

    #[test]
    fn two_discs_are_numbered_across_discs() {
        let stems = stems(&[
            ("a.flac", tags(Some("A"), Some(1), Some(2))),
            ("c.flac", tags(Some("C"), Some(2), Some(1))),
            ("b.flac", tags(Some("B"), Some(1), Some(1))),
        ]);
        assert_eq!(stems, ["03 - A", "02 - C", "01 - B"]);
    }

    #[test]
    fn missing_disc_counts_as_disc_one() {
        let stems = stems(&[
            ("a.flac", tags(Some("A"), Some(4), None)),
            ("b.flac", tags(Some("B"), Some(2), Some(1))),
        ]);
        assert_eq!(stems, ["04 - A", "02 - B"]);
    }

    #[test]
    fn missing_number_wins_over_two_discs() {
        let stems = stems(&[
            ("b.flac", tags(Some("B"), Some(1), Some(2))),
            ("c.flac", tags(Some("C"), Some(1), Some(1))),
            ("a.flac", tags(Some("A"), None, Some(1))),
        ]);
        assert_eq!(stems, ["02 - B", "03 - C", "01 - A"]);
    }

    #[test]
    fn numbers_are_padded_and_never_cut() {
        let stems = stems(&[
            ("a.flac", tags(Some("A"), Some(7), None)),
            ("b.flac", tags(Some("B"), Some(112), None)),
        ]);
        assert_eq!(stems, ["07 - A", "112 - B"]);
    }

    #[derive(Clone)]
    struct Rig {
        store: FakeStore,
        client: FakeClient,
        library: FakeLibrary,
    }

    /// Breaking Bad (2008) with these `(season, number, title)` Episodes, all Wanted.
    fn rig(episodes: &[(u16, u16, &str)]) -> Rig {
        let store = FakeStore::default();
        seed(&store, show("Breaking Bad", Some("2008-01-20")), episodes);
        Rig {
            store,
            client: FakeClient::default(),
            library: FakeLibrary::default(),
        }
    }

    fn seed(store: &FakeStore, summary: ShowSummary, episodes: &[(u16, u16, &str)]) {
        let episodes = episodes.iter().map(|&(s, n, t)| episode(s, n, t)).collect();
        assert!(block_on(store.insert_show(&Show { summary, episodes })).expect("insert"));
    }

    /// Claims the Episode under `hash(n)`, as a sent download.
    fn send(rig: &Rig, season: u16, number: u16, n: u32) {
        let claimed = block_on(rig.store.claim_download(
            TmdbId::new(7).expect("id"),
            SeasonNumber::new(season),
            EpisodeNumber::new(number),
            &hash(n),
            0,
        ))
        .expect("claim");
        assert!(claimed);
    }

    fn listed(rig: &Rig, n: u32, percent: u8, files: Vec<DownloadedFile>) {
        rig.client
            .listed
            .lock()
            .expect("lock")
            .push((hash(n), percent));
        rig.client
            .files
            .lock()
            .expect("lock")
            .push((hash(n), files));
    }

    fn mkv(n: u32) -> Vec<DownloadedFile> {
        vec![file(&format!("ep{n}.mkv"), 10)]
    }

    fn pass(rig: &Rig) -> Result<(), Error> {
        block_on(
            EpisodeImports::new(rig.store.clone(), rig.client.clone(), rig.library.clone()).run(),
        )
    }

    fn stored(rig: &Rig, season: u16, number: u16) -> LastSearch {
        let key = (7, SeasonNumber::new(season), EpisodeNumber::new(number));
        rig.store.searches.lock().expect("lock")[&key].clone()
    }

    fn imported(rig: &Rig) -> Vec<(u16, u16)> {
        let rows = rig.store.rows.lock().expect("lock");
        let (_, episodes) = &rows[&7];
        episodes
            .iter()
            .filter(|(_, in_library)| *in_library)
            .map(|(e, _)| (e.season.get(), e.number.get()))
            .collect()
    }

    fn copied(rig: &Rig) -> Vec<(String, PathBuf)> {
        let copies = rig.library.copies.lock().expect("lock");
        copies
            .iter()
            .map(|(to, from)| (to.join("/"), from.clone()))
            .collect()
    }

    fn calls(rig: &Rig) -> Vec<&'static str> {
        rig.client.calls.lock().expect("lock").clone()
    }

    #[test]
    fn completed_download_is_copied_under_its_library_name_and_marked_in_library() {
        let rig = rig(&[(1, 1, "Pilot")]);
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, vec![file("Show.S01E01/ep.MKV", 10)]);
        pass(&rig).expect("pass");
        assert_eq!(
            copied(&rig),
            [(
                "Breaking Bad (2008)/Season 01/Breaking Bad - S01E01 - Pilot.mkv".to_owned(),
                PathBuf::from("/downloads/Show.S01E01/ep.MKV"),
            )]
        );
        assert_eq!(calls(&rig), ["progress", "files"]);
        assert_eq!(imported(&rig), [(1, 1)]);
        assert_eq!(stored(&rig, 1, 1).outcome, SearchOutcome::Sent(hash(1)));
    }

    #[test]
    fn only_the_main_video_is_copied() {
        let rig = rig(&[(1, 1, "Pilot")]);
        send(&rig, 1, 1, 1);
        let files = vec![
            file("small.mp4", 5),
            file("main.mkv", 9),
            file("Sample/big.mkv", 50),
            file("subs.srt", 99),
            file("info.nfo", 99),
        ];
        listed(&rig, 1, 100, files);
        pass(&rig).expect("pass");
        let sources: Vec<_> = copied(&rig).into_iter().map(|(_, from)| from).collect();
        assert_eq!(sources, [PathBuf::from("/downloads/main.mkv")]);
    }

    #[test]
    fn no_video_or_unlisted_files_store_their_error() {
        let rows = [
            (
                "no video",
                false,
                vec![file("a.srt", 1), file("b.nfo", 2)],
                "the download has no video file",
            ),
            (
                "files down",
                true,
                mkv(1),
                "the torrent client did not list the download's files",
            ),
        ];
        for (row, files_down, files, error) in rows {
            let rig = rig(&[(1, 1, "Pilot")]);
            send(&rig, 1, 1, 1);
            listed(&rig, 1, 100, files);
            *rig.client.files_down.lock().expect("lock") = files_down;
            pass(&rig).expect("pass");
            assert_eq!(
                stored(&rig, 1, 1).import_error.as_deref(),
                Some(error),
                "{row}"
            );
            assert_eq!(copied(&rig), [], "{row}");
            assert_eq!(imported(&rig), [], "{row}");
        }
    }

    #[test]
    fn unfinished_download_is_not_imported() {
        let rig = rig(&[(1, 1, "Pilot")]);
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 99, mkv(1));
        pass(&rig).expect("pass");
        assert_eq!(calls(&rig), ["progress"]);
        assert_eq!(copied(&rig), []);
        assert_eq!(stored(&rig, 1, 1).import_error, None);
    }

    #[test]
    fn progress_is_matched_to_its_own_download() {
        let rig = rig(&[(1, 1, "Pilot"), (1, 2, "Cat")]);
        send(&rig, 1, 1, 1);
        send(&rig, 1, 2, 2);
        listed(&rig, 1, 100, mkv(1));
        listed(&rig, 2, 50, mkv(2));
        pass(&rig).expect("pass");
        assert_eq!(calls(&rig), ["progress", "files"]);
        assert_eq!(imported(&rig), [(1, 1)]);
    }

    #[test]
    fn nothing_sent_makes_no_client_call() {
        let rig = rig(&[(1, 1, "Pilot")]);
        pass(&rig).expect("pass");
        assert_eq!(calls(&rig), [] as [&str; 0]);
    }

    #[test]
    fn episode_in_the_library_is_not_imported_again() {
        let rig = rig(&[(1, 1, "Pilot")]);
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, mkv(1));
        pass(&rig).expect("first pass");
        let again = Rig {
            client: FakeClient {
                listed: Arc::clone(&rig.client.listed),
                ..FakeClient::default()
            },
            library: FakeLibrary::default(),
            ..rig
        };
        pass(&again).expect("second pass");
        assert_eq!(calls(&again), [] as [&str; 0]);
        assert_eq!(copied(&again), []);
    }

    #[test]
    fn episode_without_a_sent_download_is_not_a_candidate() {
        let rig = rig(&[(1, 1, "Pilot"), (1, 2, "Cat")]);
        for (number, outcome) in [(1, SearchOutcome::Failed), (2, SearchOutcome::NotFound)] {
            let search = LastSearch {
                at: 0,
                outcome,
                import_error: None,
            };
            block_on(rig.store.record_search(
                TmdbId::new(7).expect("id"),
                SeasonNumber::new(1),
                EpisodeNumber::new(number),
                &search,
            ))
            .expect("record");
        }
        listed(&rig, 0, 100, mkv(0));
        pass(&rig).expect("pass");
        assert_eq!(calls(&rig), [] as [&str; 0]);
    }

    #[test]
    fn download_is_matched_to_the_episode_by_season_and_number() {
        let rig = rig(&[(1, 1, "Pilot"), (2, 1, "Return"), (1, 2, "Cat")]);
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, mkv(1));
        pass(&rig).expect("pass");
        let to: Vec<_> = copied(&rig).into_iter().map(|(to, _)| to).collect();
        assert_eq!(
            to,
            ["Breaking Bad (2008)/Season 01/Breaking Bad - S01E01 - Pilot.mkv"]
        );
        assert_eq!(imported(&rig), [(1, 1)]);
    }

    #[test]
    fn show_without_stored_episodes_does_not_stop_the_pass() {
        let mut rig = rig(&[(1, 1, "Pilot")]);
        let ghost = ShowSummary {
            id: TmdbId::new(8).expect("non-zero"),
            ..show("A ghost", None)
        };
        rig.store.ghosts = vec![ghost];
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, mkv(1));
        pass(&rig).expect("pass");
        assert_eq!(imported(&rig), [(1, 1)]);
    }

    #[test]
    fn failed_copy_keeps_the_episode_wanted_and_stores_the_error() {
        let mut rig = rig(&[(1, 1, "Pilot")]);
        rig.library.fail = Some("Input/output error (os error 5)".to_owned());
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, mkv(1));
        pass(&rig).expect("pass");
        assert_eq!(imported(&rig), []);
        let last = stored(&rig, 1, 1);
        assert_eq!(last.outcome, SearchOutcome::Sent(hash(1)));
        assert_eq!(
            last.import_error.as_deref(),
            Some("could not copy into the Library: Input/output error (os error 5)")
        );
    }

    #[test]
    fn stored_import_error_is_capped() {
        let mut rig = rig(&[(1, 1, "Pilot")]);
        rig.library.fail = Some("é".repeat(1000));
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, mkv(1));
        pass(&rig).expect("pass");
        let error = stored(&rig, 1, 1).import_error.expect("an error");
        assert_eq!(error.chars().count(), IMPORT_ERROR_MAX_CHARS);
        assert!(error.starts_with("could not copy into the Library: é"));
    }

    #[test]
    fn failed_import_is_retried_and_success_clears_the_error() {
        let mut rig = rig(&[(1, 1, "Pilot")]);
        rig.library.fail = Some("busy".to_owned());
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, mkv(1));
        pass(&rig).expect("first pass");
        assert!(stored(&rig, 1, 1).import_error.is_some());
        rig.library.fail = None;
        pass(&rig).expect("second pass");
        assert_eq!(imported(&rig), [(1, 1)]);
        assert_eq!(stored(&rig, 1, 1).import_error, None);
    }

    #[test]
    fn client_down_ends_the_pass_and_stores_nothing() {
        let rig = rig(&[(1, 1, "Pilot")]);
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, mkv(1));
        *rig.client.progress_down.lock().expect("lock") = true;
        assert!(matches!(pass(&rig), Err(Error::TorrentClient)));
        assert_eq!(calls(&rig), ["progress"]);
        assert_eq!(stored(&rig, 1, 1).import_error, None);
        assert_eq!(imported(&rig), []);
    }

    #[test]
    fn episode_reclaimed_during_the_copy_is_not_marked() {
        let mut rig = rig(&[(1, 1, "Pilot")]);
        rig.library.reclaim = Some((rig.store.clone(), hash(9)));
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, mkv(1));
        pass(&rig).expect("pass");
        assert_eq!(imported(&rig), []);
        let last = stored(&rig, 1, 1);
        assert_eq!(last.outcome, SearchOutcome::Sent(hash(9)));
        assert_eq!(last.import_error, None);
        assert_eq!(
            copied(&rig),
            [(
                "Breaking Bad (2008)/Season 01/Breaking Bad - S01E01 - Pilot.mkv".to_owned(),
                PathBuf::from("/downloads/ep1.mkv"),
            )]
        );
    }

    #[test]
    fn failure_after_a_reclaim_leaves_the_new_claim_clean() {
        let mut rig = rig(&[(1, 1, "Pilot")]);
        rig.library.reclaim = Some((rig.store.clone(), hash(9)));
        rig.library.fail = Some("busy".to_owned());
        send(&rig, 1, 1, 1);
        listed(&rig, 1, 100, mkv(1));
        pass(&rig).expect("pass");
        let last = stored(&rig, 1, 1);
        assert_eq!(last.outcome, SearchOutcome::Sent(hash(9)));
        assert_eq!(last.import_error, None);
    }

    #[test]
    fn store_failure_stops_the_pass() {
        let mut rig = rig(&[(1, 1, "Pilot"), (1, 2, "Cat")]);
        send(&rig, 1, 1, 1);
        send(&rig, 1, 2, 2);
        listed(&rig, 1, 100, mkv(1));
        listed(&rig, 2, 100, mkv(2));
        rig.store.fail_records = true;
        assert!(matches!(pass(&rig), Err(Error::Store)));
        assert_eq!(copied(&rig).len(), 1);
    }

    #[test]
    fn failure_write_error_stops_the_pass() {
        let mut rig = rig(&[(1, 1, "Pilot"), (1, 2, "Cat")]);
        rig.library.fail = Some("busy".to_owned());
        send(&rig, 1, 1, 1);
        send(&rig, 1, 2, 2);
        listed(&rig, 1, 100, mkv(1));
        listed(&rig, 2, 100, mkv(2));
        rig.store.fail_records = true;
        assert!(matches!(pass(&rig), Err(Error::Store)));
        assert_eq!(calls(&rig), ["progress", "files"]);
    }

    #[test]
    fn sent_download_of_a_left_out_episode_is_imported() {
        let rig = rig(&[(1, 1, "Pilot")]);
        let id = TmdbId::new(7).expect("id");
        let aired = Episode {
            air_date: AirDate::parse("2008-01-20"),
            ..episode(1, 1, "Pilot")
        };
        block_on(rig.store.update_episodes(id, &[aired])).expect("update");
        send(&rig, 1, 1, 1);
        let from = AirDate::parse("2024-06-15").expect("date");
        rig.store.wanted_from.lock().expect("lock").insert(7, from);
        listed(&rig, 1, 100, mkv(1));
        pass(&rig).expect("pass");
        assert_eq!(imported(&rig), [(1, 1)]);
    }
}
