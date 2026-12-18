use std::path::{Path, PathBuf};

use crate::Error;
use crate::movies::Movie;
use crate::releases::{InfoHash, TorrentClient};
use crate::shows::{Episode, SearchOutcome, ShowStore, ShowSummary};

/// The most characters of an import failure the store keeps.
pub(crate) const IMPORT_ERROR_MAX_CHARS: usize = 200;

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

/// Why a completed download could not be imported; its text is what the Episode keeps.
#[derive(Debug, thiserror::Error)]
enum ImportError {
    #[error("the torrent client did not list the download's files")]
    Files,
    #[error("the download has no video file")]
    NoVideo,
    #[error("could not copy into the Library: {0}")]
    Copy(String),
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

    /// One pass over the Wanted Episodes with a sent download. An import that fails keeps the
    /// Episode Wanted and claimed with its error, and the next pass tries it again.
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
            .map_err(|error| match error {
                Error::Library(message) => ImportError::Copy(message),
                other => ImportError::Copy(other.to_string()),
            })
    };
    copy.await.map_err(|error| {
        error
            .to_string()
            .chars()
            .take(IMPORT_ERROR_MAX_CHARS)
            .collect()
    })
}

const VIDEO_EXTENSIONS: [&str; 7] = ["mkv", "mp4", "avi", "m4v", "mov", "ts", "wmv"];

/// The largest non-sample video file of a download, with its whitelisted lowercase extension.
#[must_use]
pub fn main_video(files: &[DownloadedFile]) -> Option<(&DownloadedFile, &'static str)> {
    let mut best: Option<(&DownloadedFile, &'static str)> = None;
    for file in files {
        let Some(ext) = video_extension(&file.path) else {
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

fn video_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    VIDEO_EXTENSIONS
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(ext))
}

fn is_sample(path: &Path) -> bool {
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
}
