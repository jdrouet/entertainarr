use std::path::{Path, PathBuf};

use crate::Error;
use crate::shows::{Episode, ShowSummary};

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

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the import use case calls it in a later change")
    )]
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
    use super::*;
    use crate::shows::{AirDate, EpisodeNumber, SeasonNumber, TmdbId};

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
}
