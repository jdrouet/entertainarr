//! The sonarr Migration: sonarr's Shows and the Episode files it has on disk.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use crate::{EpisodeNumber, Error, Metadata, Principal, SeasonNumber, Show, TvdbId, TvdbLookup};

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

/// The source an Admin enters for one Migration run; it is never stored.
pub struct MigrationRequest<'a> {
    pub url: &'a str,
    pub api_key: &'a str,
    /// The source's path prefix, replaced by `to`; both blank means no mapping.
    pub from: &'a str,
    /// entertainarr's prefix that replaces `from`.
    pub to: &'a str,
}

impl fmt::Debug for MigrationRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MigrationRequest")
            .field("url", &"<redacted>")
            .field("api_key", &"<redacted>")
            .field("from", &self.from)
            .field("to", &self.to)
            .finish()
    }
}

/// Why an item from a Migration source was not migrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NotMigrated {
    /// It has no TVDB id, or TMDB has no Show for it.
    NoTmdbShow,
    /// It has no TMDB id, or TMDB has no Movie with it.
    NoTmdbMovie,
    /// It has no `MusicBrainz` id, or `MusicBrainz` has no Artist with it.
    NoMusicBrainzArtist,
    /// A file of it (a non-special one, for a Show) has no path, or a path outside its Library
    /// after the path mapping; for an Artist, also an Album whose files share no folder strictly
    /// inside it.
    OutsideLibrary,
}

/// What a sonarr Migration did. Both lists are ordered by title, then by their other part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SonarrMigrationReport {
    pub migrated: usize,
    pub not_migrated: Vec<(String, NotMigrated)>,
    /// Per migrated series, its files' (season, number) that match no TMDB Episode, ascending.
    pub unmatched: Vec<(String, Vec<(SeasonNumber, EpisodeNumber)>)>,
}

/// Turns the Admin's sonarr series into Subscriptions, with the Episode files sonarr has.
#[derive(Debug)]
pub struct SonarrMigration<M, S, K> {
    metadata: M,
    store: S,
    source: K,
    library: PathBuf,
}

impl<M: Metadata + TvdbLookup, S: SonarrMigrationStore, K: SonarrSource> SonarrMigration<M, S, K> {
    /// `library` is `library.tv`: every migrated file must be strictly inside it.
    #[must_use]
    pub fn new(metadata: M, store: S, source: K, library: PathBuf) -> Self {
        Self {
            metadata,
            store,
            source,
            library,
        }
    }

    /// Migrates each sonarr series whose TVDB id finds a TMDB Show and whose files are all
    /// strictly inside `library.tv` after the path mapping, one series at a time; specials are
    /// left out.
    ///
    /// # Errors
    /// `Forbidden` for a User, then `PathMapping`, then `InvalidSonarr` for a blank URL or key, all
    /// before sonarr is called. Else the first sonarr, metadata or store error stops the run;
    /// series stored before it stay stored.
    pub async fn run(
        &self,
        by: &Principal,
        request: &MigrationRequest<'_>,
    ) -> Result<SonarrMigrationReport, Error> {
        by.authorize_admin()?;
        let mapping = PathMapping::parse(request.from, request.to)?;
        if request.url.trim().is_empty() || request.api_key.trim().is_empty() {
            return Err(Error::InvalidSonarr);
        }
        let mut report = SonarrMigrationReport::default();
        for series in self.source.shows(request.url, request.api_key).await? {
            let Some(tvdb_id) = series.tvdb_id else {
                report
                    .not_migrated
                    .push((series.title, NotMigrated::NoTmdbShow));
                continue;
            };
            let files: Option<Vec<_>> = series
                .files
                .into_iter()
                .filter(|f| f.season.get() != 0)
                .map(|f| {
                    Some((
                        f.season,
                        f.number,
                        library_file(&f.path?, mapping.as_ref(), &self.library)?,
                    ))
                })
                .collect();
            let Some(files) = files else {
                report
                    .not_migrated
                    .push((series.title, NotMigrated::OutsideLibrary));
                continue;
            };
            let Some(mut show) = self.tmdb_show(tvdb_id).await? else {
                report
                    .not_migrated
                    .push((series.title, NotMigrated::NoTmdbShow));
                continue;
            };
            show.episodes.retain(|e| e.season.get() != 0);
            let (files, unmatched): (Vec<_>, Vec<_>) =
                files.into_iter().partition(|(season, number, _)| {
                    show.episodes
                        .iter()
                        .any(|e| (e.season, e.number) == (*season, *number))
                });
            self.store.migrate_show(&show, &files).await?;
            report.migrated += 1;
            if !unmatched.is_empty() {
                let mut numbers: Vec<_> = unmatched.into_iter().map(|(s, n, _)| (s, n)).collect();
                numbers.sort();
                report.unmatched.push((series.title, numbers));
            }
        }
        report.not_migrated.sort();
        report.unmatched.sort();
        Ok(report)
    }

    async fn tmdb_show(&self, tvdb_id: TvdbId) -> Result<Option<Show>, Error> {
        match self.metadata.show_by_tvdb(tvdb_id).await? {
            Some(id) => self.metadata.show(id).await,
            None => Ok(None),
        }
    }
}

/// Replaces a source's path prefix with entertainarr's, for a source that mounts the Library elsewhere.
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

    /// The Admin's mapping: `None` when both prefixes are blank.
    ///
    /// # Errors
    /// [`Error::PathMapping`] unless both are blank or [`PathMapping::new`] accepts them as given.
    pub fn parse(from: &str, to: &str) -> Result<Option<Self>, Error> {
        if from.trim().is_empty() && to.trim().is_empty() {
            return Ok(None);
        }
        Self::new(from, to).map(Some).ok_or(Error::PathMapping)
    }
}

/// Where a source's file is in a Library: `path` with the mapping's prefix replaced, normalised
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
    use std::collections::BTreeMap;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::fakes::{FakeMetadata, FakeMigrationStore, FakeSonarr, admin, alice};
    use crate::{Episode, ShowSummary, TmdbId, block_on};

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
    fn blank_mapping_is_none_and_a_half_or_padded_one_is_refused() {
        for (from, to) in [("", ""), (" ", "\t")] {
            assert!(
                matches!(PathMapping::parse(from, to), Ok(None)),
                "row ({from:?}, {to:?}) is no mapping"
            );
        }
        assert!(
            matches!(PathMapping::parse("/tv", "/data/tv"), Ok(Some(_))),
            "row (/tv, /data/tv) is a mapping"
        );
        for (from, to) in [("/tv", ""), ("", "/data/tv"), (" /tv", "/data/tv")] {
            assert!(
                matches!(PathMapping::parse(from, to), Err(Error::PathMapping)),
                "row ({from:?}, {to:?}) is refused"
            );
        }
    }

    #[test]
    fn migration_request_debug_hides_the_url_and_key() {
        let req = MigrationRequest {
            url: "http://user:hunter2@sonarr.example:8989",
            api_key: "secret-key",
            from: "/sonarr-root",
            to: "/data/tv",
        };
        let out = format!("{req:?}");
        for hidden in ["secret-key", "sonarr.example", "hunter2"] {
            assert!(!out.contains(hidden), "{hidden} is hidden");
        }
        for shown in ["/sonarr-root", "/data/tv"] {
            assert!(out.contains(shown), "{shown} is shown");
        }
        assert!(out.contains("<redacted>"));
        assert!(out.contains("MigrationRequest"));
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
        assert_eq!(
            Error::PathMapping.to_string(),
            "a path mapping needs two absolute paths without .."
        );
    }

    const REQUEST: MigrationRequest<'static> = MigrationRequest {
        url: "http://sonarr.local",
        api_key: "key",
        from: "",
        to: "",
    };

    const MAPPED: MigrationRequest<'static> = MigrationRequest {
        url: "http://sonarr.local",
        api_key: "key",
        from: "/sonarr",
        to: "/",
    };

    const RIG_LIBRARY: &str = "/tv";

    type Stored = (
        TmdbId,
        Vec<(SeasonNumber, EpisodeNumber)>,
        Vec<(SeasonNumber, EpisodeNumber, String)>,
    );

    fn season(n: u16) -> SeasonNumber {
        SeasonNumber::new(n)
    }

    fn episode(n: u16) -> EpisodeNumber {
        EpisodeNumber::new(n)
    }

    fn file(s: u16, n: u16, path: Option<&str>) -> SonarrFile {
        SonarrFile {
            season: season(s),
            number: episode(n),
            path: path.map(str::to_owned),
        }
    }

    fn series(title: &str, tvdb: u32, files: Vec<SonarrFile>) -> SonarrShow {
        SonarrShow {
            title: title.to_owned(),
            tvdb_id: TvdbId::new(tvdb),
            files,
        }
    }

    fn tmdb_show(id: u32, title: &str, episodes: &[(u16, u16)]) -> Show {
        Show {
            summary: ShowSummary {
                id: TmdbId::new(id).expect("id"),
                title: title.to_owned(),
                first_air_date: None,
                poster_url: None,
                origin_country: None,
            },
            episodes: episodes
                .iter()
                .map(|&(s, n)| Episode {
                    season: season(s),
                    number: episode(n),
                    title: format!("S{s}E{n}"),
                    air_date: None,
                })
                .collect(),
        }
    }

    fn metadata(tvdb: &[(u32, u32)], shows: Vec<Show>) -> FakeMetadata {
        FakeMetadata {
            tvdb: BTreeMap::from_iter(tvdb.iter().copied()),
            shows: Arc::new(Mutex::new(shows)),
            ..FakeMetadata::default()
        }
    }

    fn numbers(pairs: &[(u16, u16)]) -> Vec<(SeasonNumber, EpisodeNumber)> {
        pairs
            .iter()
            .map(|&(s, n)| (season(s), episode(n)))
            .collect()
    }

    fn stored(id: u32, episodes: &[(u16, u16)], files: &[(u16, u16, &str)]) -> Stored {
        (
            TmdbId::new(id).expect("id"),
            numbers(episodes),
            files
                .iter()
                .map(|&(s, n, p)| (season(s), episode(n), p.to_owned()))
                .collect(),
        )
    }

    fn migrate(
        metadata: &FakeMetadata,
        store: &FakeMigrationStore,
        sonarr: &FakeSonarr,
        by: &Principal,
        request: &MigrationRequest<'_>,
    ) -> Result<SonarrMigrationReport, Error> {
        block_on(
            SonarrMigration::new(
                metadata.clone(),
                store.clone(),
                sonarr.clone(),
                PathBuf::from(RIG_LIBRARY),
            )
            .run(by, request),
        )
    }

    /// Runs `request` against one matching series, Andor.
    fn andor_rig(
        by: &Principal,
        request: &MigrationRequest<'_>,
    ) -> (
        Result<SonarrMigrationReport, Error>,
        FakeSonarr,
        FakeMigrationStore,
    ) {
        let sonarr = FakeSonarr {
            shows: vec![series(
                "Andor",
                393_189,
                vec![file(1, 1, Some("/tv/a.mkv"))],
            )],
            ..FakeSonarr::default()
        };
        let metadata = metadata(
            &[(393_189, 83867)],
            vec![tmdb_show(83867, "Andor", &[(1, 1)])],
        );
        let store = FakeMigrationStore::default();
        let result = migrate(&metadata, &store, &sonarr, by, request);
        (result, sonarr, store)
    }

    fn run(
        metadata: &FakeMetadata,
        store: &FakeMigrationStore,
        sonarr: &FakeSonarr,
        by: &Principal,
    ) -> Result<SonarrMigrationReport, Error> {
        migrate(metadata, store, sonarr, by, &REQUEST)
    }

    fn stored_ids(store: &FakeMigrationStore) -> Vec<u32> {
        store
            .migrated
            .lock()
            .expect("lock")
            .iter()
            .map(|(id, ..)| id.get())
            .collect()
    }

    #[test]
    fn each_matched_series_becomes_a_subscription_with_its_files() {
        let sonarr = FakeSonarr {
            shows: vec![
                series(
                    "Breaking Bad",
                    81189,
                    vec![
                        file(1, 2, Some("/tv/bb/e2-3.mkv")),
                        file(1, 1, Some("/tv/bb/e1.mkv")),
                        file(1, 3, Some("/tv/bb/e2-3.mkv")),
                        file(0, 1, Some("/tv/bb/s0.mkv")),
                    ],
                ),
                series("Andor", 393_189, vec![file(1, 1, Some("/tv/andor/e1.mkv"))]),
            ],
            ..FakeSonarr::default()
        };
        let metadata = metadata(
            &[(81189, 1396), (393_189, 83867)],
            vec![
                tmdb_show(
                    1396,
                    "Breaking Bad",
                    &[(0, 1), (1, 1), (1, 2), (1, 3), (1, 4)],
                ),
                tmdb_show(83867, "Andor", &[(1, 1)]),
            ],
        );
        let store = FakeMigrationStore::default();

        let report = run(&metadata, &store, &sonarr, &admin());

        assert_eq!(
            report.expect("run"),
            SonarrMigrationReport {
                migrated: 2,
                not_migrated: vec![],
                unmatched: vec![],
            }
        );
        assert_eq!(
            store.migrated.lock().expect("lock").clone(),
            vec![
                stored(
                    1396,
                    &[(1, 1), (1, 2), (1, 3), (1, 4)],
                    &[
                        (1, 2, "/tv/bb/e2-3.mkv"),
                        (1, 1, "/tv/bb/e1.mkv"),
                        (1, 3, "/tv/bb/e2-3.mkv"),
                    ],
                ),
                stored(83867, &[(1, 1)], &[(1, 1, "/tv/andor/e1.mkv")]),
            ]
        );
    }

    #[test]
    fn files_matching_no_tmdb_episode_are_listed_per_series() {
        let sonarr = FakeSonarr {
            shows: vec![
                series(
                    "Lost",
                    73739,
                    vec![
                        file(2, 1, Some("/tv/lost/b.mkv")),
                        file(1, 9, Some("/tv/lost/a.mkv")),
                        file(1, 1, Some("/tv/lost/e1.mkv")),
                    ],
                ),
                series("Lost", 70000, vec![file(1, 2, Some("/tv/lost2/c.mkv"))]),
                series("Alias", 75000, vec![file(1, 5, Some("/tv/alias/d.mkv"))]),
            ],
            ..FakeSonarr::default()
        };
        let metadata = metadata(
            &[(73739, 4607), (70000, 5000), (75000, 6000)],
            vec![
                tmdb_show(4607, "Lost", &[(1, 1)]),
                tmdb_show(5000, "Lost", &[(1, 1)]),
                tmdb_show(6000, "Alias", &[(1, 1)]),
            ],
        );
        let store = FakeMigrationStore::default();

        let report = run(&metadata, &store, &sonarr, &admin()).expect("run");

        assert_eq!(
            report.unmatched,
            vec![
                ("Alias".to_owned(), numbers(&[(1, 5)])),
                ("Lost".to_owned(), numbers(&[(1, 2)])),
                ("Lost".to_owned(), numbers(&[(1, 9), (2, 1)])),
            ]
        );
        assert_eq!(report.migrated, 3);
        assert_eq!(
            store.migrated.lock().expect("lock").clone(),
            vec![
                stored(4607, &[(1, 1)], &[(1, 1, "/tv/lost/e1.mkv")]),
                stored(5000, &[(1, 1)], &[]),
                stored(6000, &[(1, 1)], &[]),
            ]
        );
    }

    #[test]
    fn series_without_a_tmdb_show_is_listed_by_title_and_not_stored() {
        let one = || vec![file(1, 1, Some("/tv/x.mkv"))];
        let sonarr = FakeSonarr {
            shows: vec![
                series("Zorro", 0, vec![file(1, 1, Some("/tv/z.mkv"))]),
                series("Mystery", 111, one()),
                series("Gone", 222, one()),
                series("Andor", 393_189, vec![file(1, 1, Some("/tv/andor/e1.mkv"))]),
            ],
            ..FakeSonarr::default()
        };
        let metadata = metadata(
            &[(222, 999), (393_189, 83867)],
            vec![tmdb_show(83867, "Andor", &[(1, 1)])],
        );
        let store = FakeMigrationStore::default();

        let report = run(&metadata, &store, &sonarr, &admin()).expect("run");

        assert_eq!(
            report.not_migrated,
            vec![
                ("Gone".to_owned(), NotMigrated::NoTmdbShow),
                ("Mystery".to_owned(), NotMigrated::NoTmdbShow),
                ("Zorro".to_owned(), NotMigrated::NoTmdbShow),
            ]
        );
        assert_eq!(report.migrated, 1);
        assert_eq!(report.unmatched, vec![]);
        assert_eq!(stored_ids(&store), [83867]);
        let finds: Vec<u32> = metadata
            .finds
            .lock()
            .expect("lock")
            .iter()
            .map(|id| id.get())
            .collect();
        assert_eq!(finds, [111, 222, 393_189]);
        let calls: Vec<u32> = metadata
            .calls
            .lock()
            .expect("lock")
            .iter()
            .map(|id| id.get())
            .collect();
        assert_eq!(calls, [999, 83867]);
    }

    #[test]
    fn user_cannot_run_the_migration() {
        let sonarr = FakeSonarr {
            shows: vec![series(
                "Andor",
                393_189,
                vec![file(1, 1, Some("/tv/a.mkv"))],
            )],
            ..FakeSonarr::default()
        };
        let metadata = metadata(
            &[(393_189, 83867)],
            vec![tmdb_show(83867, "Andor", &[(1, 1)])],
        );
        let store = FakeMigrationStore::default();

        let result = run(&metadata, &store, &sonarr, &alice());

        assert!(matches!(result, Err(Error::Forbidden)));
        assert_eq!(sonarr.calls.load(Ordering::SeqCst), 0);
        assert!(store.migrated.lock().expect("lock").is_empty());
        assert!(metadata.finds.lock().expect("lock").is_empty());
    }

    #[test]
    fn blank_url_or_key_is_refused_before_sonarr_is_called() {
        let rows = [
            ("", "key"),
            ("  ", "key"),
            ("http://sonarr.local", ""),
            ("http://sonarr.local", "  "),
        ];
        for (url, api_key) in rows {
            let (result, sonarr, store) = andor_rig(
                &admin(),
                &MigrationRequest {
                    url,
                    api_key,
                    ..REQUEST
                },
            );

            assert!(
                matches!(result, Err(Error::InvalidSonarr)),
                "({url:?}, {api_key:?})"
            );
            assert_eq!(
                sonarr.calls.load(Ordering::SeqCst),
                0,
                "({url:?}, {api_key:?})"
            );
            assert!(
                store.migrated.lock().expect("lock").is_empty(),
                "({url:?}, {api_key:?})"
            );
        }

        let (result, ..) = andor_rig(
            &alice(),
            &MigrationRequest {
                url: "",
                api_key: "key",
                ..REQUEST
            },
        );
        assert!(matches!(result, Err(Error::Forbidden)));
    }

    #[test]
    fn files_are_stored_at_their_mapped_library_path() {
        let sonarr = FakeSonarr {
            shows: vec![
                series(
                    "Breaking Bad",
                    81189,
                    vec![
                        file(1, 1, Some("/sonarr/tv/bb/e1.mkv")),
                        file(1, 2, Some("/sonarr/tv/bb/e2.mkv")),
                        file(1, 9, Some("/sonarr/tv/bb/e9.mkv")),
                    ],
                ),
                series(
                    "Andor",
                    393_189,
                    vec![file(1, 1, Some("/sonarr/tv/andor/e1.mkv"))],
                ),
            ],
            ..FakeSonarr::default()
        };
        let metadata = metadata(
            &[(81189, 1396), (393_189, 83867)],
            vec![
                tmdb_show(1396, "Breaking Bad", &[(1, 1), (1, 2)]),
                tmdb_show(83867, "Andor", &[(1, 1)]),
            ],
        );
        let store = FakeMigrationStore::default();

        let report = migrate(&metadata, &store, &sonarr, &admin(), &MAPPED);

        assert_eq!(
            report.expect("run"),
            SonarrMigrationReport {
                migrated: 2,
                not_migrated: vec![],
                unmatched: vec![("Breaking Bad".to_owned(), numbers(&[(1, 9)]))],
            }
        );
        assert_eq!(
            store.migrated.lock().expect("lock").clone(),
            vec![
                stored(
                    1396,
                    &[(1, 1), (1, 2)],
                    &[(1, 1, "/tv/bb/e1.mkv"), (1, 2, "/tv/bb/e2.mkv")],
                ),
                stored(83867, &[(1, 1)], &[(1, 1, "/tv/andor/e1.mkv")]),
            ]
        );
    }

    #[test]
    fn series_with_a_file_outside_the_library_is_listed_without_a_tmdb_call() {
        let sonarr = FakeSonarr {
            shows: vec![
                series("Zorro", 444, vec![file(1, 1, None)]),
                series("Zorro", 0, vec![file(1, 1, Some("/sonarr/movies/z.mkv"))]),
                series(
                    "Wire",
                    555,
                    vec![
                        file(1, 1, Some("/sonarr/tv/wire/e1.mkv")),
                        file(1, 2, Some("/sonarr/movies/w.mkv")),
                    ],
                ),
                series(
                    "Venture",
                    666,
                    vec![
                        file(1, 1, Some("/sonarr/tv/../movies/v.mkv")),
                        file(1, 2, Some("/sonarr/tv/v/e2.mkv")),
                    ],
                ),
                series("Ugly", 777, vec![file(1, 1, Some("/tv/ugly/e1.mkv"))]),
                series(
                    "Andor",
                    393_189,
                    vec![
                        file(1, 1, Some("/sonarr/tv/andor/e1.mkv")),
                        file(0, 1, Some("/sonarr/movies/s.mkv")),
                        file(0, 2, None),
                    ],
                ),
            ],
            ..FakeSonarr::default()
        };
        let metadata = metadata(
            &[(444, 1), (555, 2), (666, 3), (777, 4), (393_189, 83867)],
            vec![
                tmdb_show(1, "Zorro", &[(1, 1), (1, 2)]),
                tmdb_show(2, "Wire", &[(1, 1), (1, 2)]),
                tmdb_show(3, "Venture", &[(1, 1), (1, 2)]),
                tmdb_show(4, "Ugly", &[(1, 1), (1, 2)]),
                tmdb_show(83867, "Andor", &[(1, 1)]),
            ],
        );
        let store = FakeMigrationStore::default();

        let report = migrate(&metadata, &store, &sonarr, &admin(), &MAPPED).expect("run");

        assert_eq!(
            report.not_migrated,
            vec![
                ("Ugly".to_owned(), NotMigrated::OutsideLibrary),
                ("Venture".to_owned(), NotMigrated::OutsideLibrary),
                ("Wire".to_owned(), NotMigrated::OutsideLibrary),
                ("Zorro".to_owned(), NotMigrated::NoTmdbShow),
                ("Zorro".to_owned(), NotMigrated::OutsideLibrary),
            ]
        );
        assert_eq!(report.migrated, 1);
        assert_eq!(
            store.migrated.lock().expect("lock").clone(),
            vec![stored(83867, &[(1, 1)], &[(1, 1, "/tv/andor/e1.mkv")])]
        );
        let finds: Vec<u32> = metadata
            .finds
            .lock()
            .expect("lock")
            .iter()
            .map(|id| id.get())
            .collect();
        assert_eq!(finds, [393_189]);
        let calls: Vec<u32> = metadata
            .calls
            .lock()
            .expect("lock")
            .iter()
            .map(|id| id.get())
            .collect();
        assert_eq!(calls, [83867]);
    }

    #[test]
    fn invalid_path_mapping_is_refused_before_sonarr_is_called() {
        let request = |from, to| MigrationRequest {
            from,
            to,
            ..REQUEST
        };
        let rows = [
            ("/tv", ""),
            ("", "/tv"),
            ("tv", "/tv"),
            ("/sonarr", "tv"),
            ("/sonarr/..", "/"),
            (" /sonarr", "/"),
        ];
        for (from, to) in rows {
            let (result, sonarr, store) = andor_rig(&admin(), &request(from, to));

            assert!(
                matches!(result, Err(Error::PathMapping)),
                "({from:?}, {to:?})"
            );
            assert_eq!(sonarr.calls.load(Ordering::SeqCst), 0, "({from:?}, {to:?})");
            assert!(
                store.migrated.lock().expect("lock").is_empty(),
                "({from:?}, {to:?})"
            );
        }

        let (result, ..) = andor_rig(&alice(), &request("/tv", ""));
        assert!(matches!(result, Err(Error::Forbidden)));

        let (result, ..) = andor_rig(
            &admin(),
            &MigrationRequest {
                url: "",
                ..request("/tv", "")
            },
        );
        assert!(matches!(result, Err(Error::PathMapping)));

        let (result, _, store) = andor_rig(&admin(), &request("  ", "  "));
        assert_eq!(result.expect("blank mapping is no mapping").migrated, 1);
        assert_eq!(store.migrated.lock().expect("lock").len(), 1);
    }

    #[test]
    fn a_failure_stops_the_migration_and_keeps_earlier_series() {
        type Setup = fn(&mut FakeSonarr, &mut FakeMetadata, &mut FakeMigrationStore);
        let rows: [(&str, Error, Vec<u32>, Setup); 4] = [
            ("sonarr", Error::Sonarr, vec![], |s, _, _| {
                s.fail = true;
            }),
            ("find", Error::Metadata, vec![1396], |_, m, _| {
                m.fail_finds = vec![393_189];
            }),
            ("show", Error::Metadata, vec![1396], |_, m, _| {
                m.fail_ids = vec![83867];
            }),
            ("store", Error::Store, vec![1396], |_, _, st| {
                st.fail_id = Some(83867);
            }),
        ];
        for (label, want, want_stored, setup) in rows {
            let mut sonarr = FakeSonarr {
                shows: vec![
                    series("Breaking Bad", 81189, vec![file(1, 1, Some("/tv/bb.mkv"))]),
                    series("Andor", 393_189, vec![file(1, 1, Some("/tv/andor.mkv"))]),
                    series("Chernobyl", 360_893, vec![file(1, 1, Some("/tv/ch.mkv"))]),
                ],
                ..FakeSonarr::default()
            };
            let mut metadata = metadata(
                &[(81189, 1396), (393_189, 83867), (360_893, 87108)],
                vec![
                    tmdb_show(1396, "Breaking Bad", &[(1, 1)]),
                    tmdb_show(83867, "Andor", &[(1, 1)]),
                    tmdb_show(87108, "Chernobyl", &[(1, 1)]),
                ],
            );
            let mut store = FakeMigrationStore::default();
            setup(&mut sonarr, &mut metadata, &mut store);

            let result = run(&metadata, &store, &sonarr, &admin());

            assert_eq!(
                result.map_err(|e| e.to_string()),
                Err(want.to_string()),
                "row {label}: error"
            );
            assert_eq!(stored_ids(&store), want_stored, "row {label}: stored ids");
            assert!(
                metadata
                    .finds
                    .lock()
                    .expect("lock")
                    .iter()
                    .all(|id| id.get() != 360_893),
                "row {label}: stopped before the next series"
            );
            if label == "sonarr" {
                assert!(
                    metadata.finds.lock().expect("lock").is_empty(),
                    "row {label}: no find"
                );
            }
        }
    }
}
