//! The sonarr Migration: sonarr's Shows and the Episode files it has on disk.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::{EpisodeNumber, Error, SeasonNumber, Show, TvdbId};

/// A sonarr series and the Episodes it has a file for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SonarrShow {
    pub title: String,
    pub tvdb_id: Option<TvdbId>,
    pub files: Vec<SonarrFile>,
}

/// An Episode sonarr has a file for; `path` is `None` when sonarr gives none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SonarrFile {
    pub season: SeasonNumber,
    pub number: EpisodeNumber,
    pub path: Option<String>,
}

/// Port to a running sonarr, reached with the credentials of one run.
pub trait SonarrSource: Send + Sync + 'static {
    /// Every series in sonarr's order, each with the Episodes it has a file for.
    /// # Errors
    /// [`Error::InvalidSonarr`], [`Error::SonarrRefused`] or [`Error::Sonarr`].
    fn shows(
        &self,
        url: &str,
        api_key: &str,
    ) -> impl Future<Output = Result<Vec<SonarrShow>, Error>> + Send;
}

/// Port to the store a sonarr Migration writes to.
pub trait SonarrMigrationStore: Send + Sync + 'static {
    /// Atomically subscribes to `show` unless stored, adds or refreshes its Episodes, and puts each
    /// file's Episode in the Library at that path unless it is there already; other files are ignored.
    /// Returns [`Error::Store`], with nothing changed, if the store cannot be written.
    fn migrate_show(
        &self,
        show: &Show,
        files: &[(SeasonNumber, EpisodeNumber, String)],
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// The sonarr an Admin enters for one Migration run; it is never stored.
pub struct SonarrRequest<'a> {
    pub url: &'a str,
    pub api_key: &'a str,
}

impl fmt::Debug for SonarrRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SonarrRequest")
            .field("url", &"<redacted>")
            .field("api_key", &"<redacted>")
            .finish()
    }
}

/// Replaces sonarr's path prefix with entertainarr's, for a sonarr that mounts the Library elsewhere.
#[derive(Debug)]
pub struct PathMapping {
    from: PathBuf,
    to: PathBuf,
}

impl PathMapping {
    /// `None` unless both prefixes are absolute and have no `..` component.
    #[must_use]
    pub fn new(from: &str, to: &str) -> Option<Self> {
        let (from, to) = (Path::new(from), Path::new(to));
        (plain_absolute(from) && plain_absolute(to)).then(|| Self {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        })
    }
}

/// Where a sonarr file is in the TV Library: `path` with the mapping's prefix replaced, normalised
/// (no `.` or repeated `/`). `None` unless `path` is absolute with no `..`, starts with the
/// mapping's prefix, and the result is strictly inside `library`; prefixes compare by component.
#[must_use]
pub fn library_file(path: &str, mapping: Option<&PathMapping>, library: &Path) -> Option<String> {
    let path = Path::new(path);
    if !plain_absolute(path) {
        return None;
    }
    let mapped = match mapping {
        Some(mapping) => mapping.to.join(path.strip_prefix(&mapping.from).ok()?),
        None => path.to_path_buf(),
    };
    let mapped: PathBuf = mapped.components().collect();
    if mapped.strip_prefix(library).ok()?.as_os_str().is_empty() {
        return None;
    }
    mapped.into_os_string().into_string().ok()
}

fn plain_absolute(path: &Path) -> bool {
    path.is_absolute() && !path.components().any(|c| c == Component::ParentDir)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIBRARY: &str = "/data/tv";

    fn unmapped(path: &str) -> Option<String> {
        library_file(path, None, Path::new(LIBRARY))
    }

    fn mapped(path: &str, from: &str, to: &str) -> Option<String> {
        library_file(
            path,
            Some(&PathMapping::new(from, to).expect("valid mapping")),
            Path::new(LIBRARY),
        )
    }

    #[test]
    fn sonarr_prefix_is_replaced_by_the_library_prefix() {
        let rows = [
            (
                "/tv/Show/Season 1/S01E01.mkv",
                "/tv",
                "/data/tv",
                "/data/tv/Show/Season 1/S01E01.mkv",
            ),
            ("/tv/Show/a.mkv", "/tv/", "/data/tv/", "/data/tv/Show/a.mkv"),
            (
                "/media/Show/a.mkv",
                "/media",
                "/data/tv/sonarr",
                "/data/tv/sonarr/Show/a.mkv",
            ),
            (
                "/tv/Shöw: Ünï/a b.mkv",
                "/tv",
                "/data/tv",
                "/data/tv/Shöw: Ünï/a b.mkv",
            ),
            ("/tv//Show/a.mkv", "/tv", "/data/tv", "/data/tv/Show/a.mkv"),
        ];
        for (path, from, to, want) in rows {
            assert_eq!(
                mapped(path, from, to).as_deref(),
                Some(want),
                "row {path} with {from} -> {to}"
            );
        }
        assert_eq!(
            mapped("/tv/Show/a.mkv", "/tv", "/data/./tv").as_deref(),
            Some("/data/tv/Show/a.mkv"),
            "row /tv/Show/a.mkv with /tv -> /data/./tv"
        );
        assert_eq!(
            mapped("/tv/./Show/a.mkv", "/tv", "/data/tv").as_deref(),
            Some("/data/tv/Show/a.mkv"),
            "row /tv/./Show/a.mkv with /tv -> /data/tv"
        );
        assert_eq!(
            mapped("/Show/a.mkv", "/", "/data/tv").as_deref(),
            Some("/data/tv/Show/a.mkv"),
            "row /Show/a.mkv with / -> /data/tv"
        );
    }

    #[test]
    fn path_outside_the_sonarr_prefix_is_not_mapped() {
        for path in [
            "/tv2/Show/a.mkv",
            "/other/Show/a.mkv",
            "/data/tv/Show/a.mkv",
        ] {
            assert_eq!(
                mapped(path, "/tv", "/data/tv"),
                None,
                "row {path} is outside /tv"
            );
        }
    }

    #[test]
    fn file_must_be_strictly_inside_the_tv_library() {
        assert_eq!(
            unmapped("/data/tv/Show/a.mkv").as_deref(),
            Some("/data/tv/Show/a.mkv"),
            "row /data/tv/Show/a.mkv is inside the Library"
        );
        assert_eq!(
            unmapped("/data/tv/./Show//a.mkv").as_deref(),
            Some("/data/tv/Show/a.mkv"),
            "row /data/tv/./Show//a.mkv is normalised"
        );
        for path in [
            "/data/tv/.",
            "/data/tvshows/a.mkv",
            "/data/movies/a.mkv",
            "/data/tv",
            "/data/tv/",
        ] {
            assert_eq!(unmapped(path), None, "row {path} is not inside the Library");
        }
        assert_eq!(
            mapped("/tv/Show/a.mkv", "/tv", "/data/movies"),
            None,
            "row /tv/Show/a.mkv mapped to /data/movies"
        );
        assert_eq!(
            mapped("/tv", "/tv", "/data/tv"),
            None,
            "row /tv maps to the Library root"
        );
    }

    #[test]
    fn relative_or_parent_paths_are_refused() {
        for path in [
            "/data/tv/../movies/a.mkv",
            "Show/a.mkv",
            "C:\\tv\\a.mkv",
            "",
        ] {
            assert_eq!(unmapped(path), None, "row {path:?} is refused");
        }
        assert_eq!(
            mapped("/tv/../etc/passwd", "/tv", "/data/tv"),
            None,
            "row /tv/../etc/passwd is refused"
        );
    }

    #[test]
    fn path_mapping_needs_two_plain_absolute_prefixes() {
        assert!(
            PathMapping::new("/tv", "/data/tv").is_some(),
            "row (/tv, /data/tv) is valid"
        );
        for (from, to) in [
            ("tv", "/data/tv"),
            ("/tv", "data/tv"),
            ("/tv/..", "/data/tv"),
            ("/tv", "/data/../tv"),
            ("", "/data/tv"),
            ("/tv", ""),
        ] {
            assert!(
                PathMapping::new(from, to).is_none(),
                "row ({from:?}, {to:?}) is refused"
            );
        }
    }

    #[test]
    fn sonarr_request_debug_hides_the_url_and_key() {
        let req = SonarrRequest {
            url: "http://user:hunter2@sonarr.example:8989",
            api_key: "secret-key",
        };
        let out = format!("{req:?}");
        for hidden in ["secret-key", "sonarr.example", "hunter2"] {
            assert!(!out.contains(hidden), "{hidden} is hidden");
        }
        assert!(out.contains("<redacted>"));
        assert!(out.contains("SonarrRequest"));
    }

    #[test]
    fn sonarr_errors_name_no_value() {
        assert_eq!(
            Error::InvalidSonarr.to_string(),
            "sonarr needs an http(s) URL with a host and an API key"
        );
        assert_eq!(
            Error::SonarrRefused.to_string(),
            "sonarr refused the API key"
        );
        assert_eq!(Error::Sonarr.to_string(), "sonarr failed");
    }
}
