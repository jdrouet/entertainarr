//! The radarr Migration: radarr's Movies and the files it has on disk.

use std::path::PathBuf;

use crate::{
    Error, Metadata, MigrationRequest, Movie, NotMigrated, PathMapping, Principal, TmdbId,
    library_file,
};

/// A radarr movie; `path` is its file's path, `None` when radarr gives none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadarrMovie {
    pub title: String,
    pub tmdb_id: Option<TmdbId>,
    pub has_file: bool,
    pub path: Option<String>,
}

/// Port to a running radarr, reached with the credentials of one run.
pub trait RadarrSource: Send + Sync + 'static {
    /// Every movie in radarr's order.
    /// # Errors
    /// [`Error::InvalidRadarr`], [`Error::RadarrRefused`] or [`Error::Radarr`].
    fn movies(
        &self,
        url: &str,
        api_key: &str,
    ) -> impl Future<Output = Result<Vec<RadarrMovie>, Error>> + Send;
}

/// Port to the store a radarr Migration writes to.
pub trait RadarrMigrationStore: Send + Sync + 'static {
    /// Atomically subscribes to `movie` directly, keeping a stored Movie's data, state and claim,
    /// and puts it in the Library at `path` unless it is there already. Succeeds even if nothing
    /// changed; returns [`Error::Store`], with nothing changed, if the store cannot be written.
    fn migrate_movie(
        &self,
        movie: &Movie,
        path: Option<&str>,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// What a radarr Migration did; `not_migrated` is ordered by title, then reason.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RadarrMigrationReport {
    pub migrated: usize,
    pub not_migrated: Vec<(String, NotMigrated)>,
}

/// Turns the Admin's radarr movies into Subscriptions, with the files radarr has.
#[derive(Debug)]
pub struct RadarrMigration<M, S, K> {
    metadata: M,
    store: S,
    source: K,
    library: PathBuf,
}

impl<M: Metadata, S: RadarrMigrationStore, K: RadarrSource> RadarrMigration<M, S, K> {
    /// `library` is `library.movies`: every migrated file must be strictly inside it.
    #[must_use]
    pub fn new(metadata: M, store: S, source: K, library: PathBuf) -> Self {
        Self {
            metadata,
            store,
            source,
            library,
        }
    }

    /// Migrates each radarr movie whose TMDB id finds a TMDB Movie and whose file, if it has
    /// one, is strictly inside `library.movies` after the path mapping, one movie at a time.
    ///
    /// # Errors
    /// `Forbidden` for a User, then `PathMapping`, then `InvalidRadarr` for a blank URL or key,
    /// all before radarr is called. Else the first radarr, metadata or store error, keeping
    /// earlier movies.
    pub async fn run(
        &self,
        by: &Principal,
        request: &MigrationRequest<'_>,
    ) -> Result<RadarrMigrationReport, Error> {
        by.authorize_admin()?;
        let mapping = PathMapping::parse(request.from, request.to)?;
        if request.url.trim().is_empty() || request.api_key.trim().is_empty() {
            return Err(Error::InvalidRadarr);
        }
        let mut report = RadarrMigrationReport::default();
        for movie in self.source.movies(request.url, request.api_key).await? {
            let Some(id) = movie.tmdb_id else {
                report
                    .not_migrated
                    .push((movie.title, NotMigrated::NoTmdbMovie));
                continue;
            };
            let path = if movie.has_file {
                let Some(path) = movie
                    .path
                    .as_deref()
                    .and_then(|p| library_file(p, mapping.as_ref(), &self.library))
                else {
                    report
                        .not_migrated
                        .push((movie.title, NotMigrated::OutsideLibrary));
                    continue;
                };
                Some(path)
            } else {
                None
            };
            let Some(found) = self.metadata.movie(id).await? else {
                report
                    .not_migrated
                    .push((movie.title, NotMigrated::NoTmdbMovie));
                continue;
            };
            self.store.migrate_movie(&found, path.as_deref()).await?;
            report.migrated += 1;
        }
        report.not_migrated.sort();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::{FakeMetadata, FakeMovieMigrationStore, FakeRadarr, admin, alice};
    use crate::{MovieSummary, block_on};

    #[test]
    fn radarr_error_messages_are_fixed() {
        assert_eq!(
            Error::InvalidRadarr.to_string(),
            "radarr needs an http(s) URL with a host and an API key"
        );
        assert_eq!(
            Error::RadarrRefused.to_string(),
            "radarr refused the API key"
        );
        assert_eq!(Error::Radarr.to_string(), "radarr failed");
    }

    const REQUEST: MigrationRequest<'static> = MigrationRequest {
        url: "http://radarr.local",
        api_key: "key",
        from: "",
        to: "",
    };

    const MAPPED: MigrationRequest<'static> = MigrationRequest {
        from: "/radarr",
        to: "/",
        ..REQUEST
    };

    const RIG_LIBRARY: &str = "/movies";

    fn with_file(title: &str, tmdb: u32, path: &str) -> RadarrMovie {
        RadarrMovie {
            title: title.to_owned(),
            tmdb_id: TmdbId::new(tmdb),
            has_file: true,
            path: Some(path.to_owned()),
        }
    }

    fn without_file(title: &str, tmdb: u32) -> RadarrMovie {
        RadarrMovie {
            has_file: false,
            path: None,
            ..with_file(title, tmdb, "")
        }
    }

    fn tmdb_movie(id: u32, title: &str) -> Movie {
        Movie {
            summary: MovieSummary {
                id: TmdbId::new(id).expect("id"),
                title: title.to_owned(),
                release_date: None,
                poster_url: None,
            },
            digital_release: None,
            physical_release: None,
        }
    }

    fn radarr(movies: Vec<RadarrMovie>) -> FakeRadarr {
        FakeRadarr {
            movies,
            ..FakeRadarr::default()
        }
    }

    fn metadata(movies: Vec<Movie>) -> FakeMetadata {
        FakeMetadata {
            movies,
            ..FakeMetadata::default()
        }
    }

    fn migrate(
        radarr: &FakeRadarr,
        metadata: &FakeMetadata,
        store: &FakeMovieMigrationStore,
    ) -> Result<RadarrMigrationReport, Error> {
        migrate_as(&admin(), &REQUEST, radarr, metadata, store)
    }

    fn migrate_as(
        by: &Principal,
        request: &MigrationRequest<'_>,
        radarr: &FakeRadarr,
        metadata: &FakeMetadata,
        store: &FakeMovieMigrationStore,
    ) -> Result<RadarrMigrationReport, Error> {
        block_on(
            RadarrMigration::new(
                metadata.clone(),
                store.clone(),
                radarr.clone(),
                PathBuf::from(RIG_LIBRARY),
            )
            .run(by, request),
        )
    }

    fn andor_rig(
        by: &Principal,
        request: &MigrationRequest<'_>,
    ) -> (
        Result<RadarrMigrationReport, Error>,
        FakeRadarr,
        FakeMovieMigrationStore,
    ) {
        let radarr = radarr(vec![with_file("Andor", 1, "/movies/andor.mkv")]);
        let metadata = metadata(vec![tmdb_movie(1, "Andor")]);
        let store = FakeMovieMigrationStore::default();
        let result = migrate_as(by, request, &radarr, &metadata, &store);
        (result, radarr, store)
    }

    fn stored(store: &FakeMovieMigrationStore) -> Vec<(u32, Option<String>)> {
        store
            .migrated
            .lock()
            .expect("lock")
            .iter()
            .map(|(id, path)| (id.get(), path.clone()))
            .collect()
    }

    fn calls(metadata: &FakeMetadata) -> Vec<u32> {
        metadata
            .calls
            .lock()
            .expect("lock")
            .iter()
            .map(|id| id.get())
            .collect()
    }

    fn requests(radarr: &FakeRadarr) -> Vec<(String, String)> {
        radarr.requests.lock().expect("lock").clone()
    }

    #[test]
    fn each_radarr_movie_becomes_a_subscription_with_its_file() {
        let radarr = radarr(vec![
            with_file("Zulu", 603, "/movies/./Zulu//z.mkv"),
            without_file("Alpha", 13),
        ]);
        let metadata = metadata(vec![tmdb_movie(13, "Alpha"), tmdb_movie(603, "Zulu")]);
        let store = FakeMovieMigrationStore::default();

        let report = migrate(&radarr, &metadata, &store);

        assert_eq!(
            report.expect("run"),
            RadarrMigrationReport {
                migrated: 2,
                not_migrated: vec![],
            }
        );
        assert_eq!(
            stored(&store),
            [(603, Some("/movies/Zulu/z.mkv".to_owned())), (13, None)]
        );
        assert_eq!(calls(&metadata), [603, 13]);
    }

    #[test]
    fn movie_without_a_tmdb_movie_is_listed_by_title_and_not_stored() {
        let radarr = radarr(vec![
            with_file("Zorro", 0, "/other/z.mkv"),
            without_file("Mystery", 99),
            without_file("Andor", 1),
        ]);
        let metadata = metadata(vec![tmdb_movie(1, "Andor")]);
        let store = FakeMovieMigrationStore::default();

        let report = migrate(&radarr, &metadata, &store).expect("run");

        assert_eq!(
            report.not_migrated,
            [
                ("Mystery".to_owned(), NotMigrated::NoTmdbMovie),
                ("Zorro".to_owned(), NotMigrated::NoTmdbMovie),
            ]
        );
        assert_eq!(report.migrated, 1);
        assert_eq!(stored(&store), [(1, None)]);
        assert_eq!(calls(&metadata), [99, 1]);
    }

    #[test]
    fn movie_with_a_file_outside_the_library_is_listed_without_a_tmdb_call() {
        let radarr = radarr(vec![
            RadarrMovie {
                path: None,
                ..with_file("Wire", 13, "")
            },
            with_file("Andor", 1, "/movies/andor.mkv"),
            with_file("Venture", 12, "/movies/../other/v.mkv"),
            without_file("Brazil", 2),
            with_file("Ugly", 11, "/other/u.mkv"),
            with_file("Chernobyl", 3, "/movies/ch.mkv"),
            RadarrMovie {
                path: Some("/other/d.mkv".to_owned()),
                ..without_file("Dune", 4)
            },
        ]);
        let metadata = metadata(
            [
                (1, "Andor"),
                (2, "Brazil"),
                (3, "Chernobyl"),
                (4, "Dune"),
                (11, "Ugly"),
                (12, "Venture"),
                (13, "Wire"),
            ]
            .into_iter()
            .map(|(id, title)| tmdb_movie(id, title))
            .collect(),
        );
        let store = FakeMovieMigrationStore::default();

        let report = migrate(&radarr, &metadata, &store).expect("run");

        assert_eq!(
            report.not_migrated,
            [
                ("Ugly".to_owned(), NotMigrated::OutsideLibrary),
                ("Venture".to_owned(), NotMigrated::OutsideLibrary),
                ("Wire".to_owned(), NotMigrated::OutsideLibrary),
            ]
        );
        assert_eq!(report.migrated, 4);
        assert_eq!(
            stored(&store),
            [
                (1, Some("/movies/andor.mkv".to_owned())),
                (2, None),
                (3, Some("/movies/ch.mkv".to_owned())),
                (4, None),
            ]
        );
        assert_eq!(calls(&metadata), [1, 2, 3, 4]);
    }

    #[test]
    fn movie_file_is_stored_at_its_mapped_library_path() {
        let radarr = radarr(vec![
            with_file("Zulu", 603, "/radarr/movies/Zulu/z.mkv"),
            with_file("Ugly", 11, "/movies/u.mkv"),
            with_file("Andor", 1, "/radarr/movies/a.mkv"),
            with_file("Venture", 12, "/radarr/other/v.mkv"),
            without_file("Brazil", 2),
        ]);
        let metadata = metadata(
            [
                (603, "Zulu"),
                (11, "Ugly"),
                (1, "Andor"),
                (12, "Venture"),
                (2, "Brazil"),
            ]
            .into_iter()
            .map(|(id, title)| tmdb_movie(id, title))
            .collect(),
        );
        let store = FakeMovieMigrationStore::default();

        let report = migrate_as(&admin(), &MAPPED, &radarr, &metadata, &store).expect("run");

        assert_eq!(
            report.not_migrated,
            [
                ("Ugly".to_owned(), NotMigrated::OutsideLibrary),
                ("Venture".to_owned(), NotMigrated::OutsideLibrary),
            ]
        );
        assert_eq!(report.migrated, 3);
        assert_eq!(
            stored(&store),
            [
                (603, Some("/movies/Zulu/z.mkv".to_owned())),
                (1, Some("/movies/a.mkv".to_owned())),
                (2, None),
            ]
        );
        assert_eq!(calls(&metadata), [603, 1, 2]);
        assert_eq!(
            requests(&radarr),
            [("http://radarr.local".to_owned(), "key".to_owned())]
        );
    }

    #[test]
    fn invalid_path_mapping_is_refused_before_radarr_is_called() {
        let request = |from, to| MigrationRequest {
            from,
            to,
            ..REQUEST
        };
        for (from, to) in [
            ("/movies", ""),
            ("", "/movies"),
            ("movies", "/"),
            ("/radarr/..", "/"),
            (" /radarr", "/"),
        ] {
            let (result, radarr, store) = andor_rig(&admin(), &request(from, to));

            assert!(
                matches!(result, Err(Error::PathMapping)),
                "({from:?}, {to:?})"
            );
            assert!(requests(&radarr).is_empty(), "({from:?}, {to:?})");
            assert!(stored(&store).is_empty(), "({from:?}, {to:?})");
        }

        let (result, ..) = andor_rig(&alice(), &request("/movies", ""));
        assert!(matches!(result, Err(Error::Forbidden)));

        let (result, ..) = andor_rig(
            &admin(),
            &MigrationRequest {
                url: "",
                ..request("/movies", "")
            },
        );
        assert!(matches!(result, Err(Error::PathMapping)));

        let (result, _, store) = andor_rig(&admin(), &request("  ", "  "));
        assert_eq!(result.expect("blank mapping is no mapping").migrated, 1);
        assert_eq!(stored(&store).len(), 1);
    }

    #[test]
    fn user_cannot_run_the_radarr_migration() {
        let (result, radarr, store) = andor_rig(&alice(), &REQUEST);
        assert!(matches!(result, Err(Error::Forbidden)));
        assert!(requests(&radarr).is_empty(), "alice");
        assert!(stored(&store).is_empty(), "alice");

        let (result, _, store) = andor_rig(&admin(), &REQUEST);
        assert_eq!(result.expect("an Admin runs it").migrated, 1);
        assert_eq!(stored(&store).len(), 1);
    }

    #[test]
    fn blank_url_or_key_is_refused_before_radarr_is_called() {
        for (url, api_key) in [
            ("", "key"),
            ("  ", "key"),
            ("http://radarr.local", ""),
            ("http://radarr.local", "  "),
        ] {
            let (result, radarr, store) = andor_rig(
                &admin(),
                &MigrationRequest {
                    url,
                    api_key,
                    ..REQUEST
                },
            );

            assert!(
                matches!(result, Err(Error::InvalidRadarr)),
                "({url:?}, {api_key:?})"
            );
            assert!(requests(&radarr).is_empty(), "({url:?}, {api_key:?})");
            assert!(stored(&store).is_empty(), "({url:?}, {api_key:?})");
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
    fn a_failure_stops_the_radarr_migration_and_keeps_earlier_movies() {
        type Setup = fn(&mut FakeRadarr, &mut FakeMetadata, &mut FakeMovieMigrationStore);
        type Row = (&'static str, Error, Vec<u32>, Vec<u32>, Setup);
        let rows: [Row; 3] = [
            ("radarr", Error::Radarr, vec![], vec![], |r, _, _| {
                r.fail = true;
            }),
            (
                "metadata",
                Error::Metadata,
                vec![1],
                vec![1, 2],
                |_, m, _| {
                    m.fail_ids = vec![2];
                },
            ),
            ("store", Error::Store, vec![1], vec![1, 2], |_, _, s| {
                s.fail_id = Some(2);
            }),
        ];
        for (label, want, want_stored, want_calls, setup) in rows {
            let mut radarr = radarr(vec![
                without_file("Andor", 1),
                without_file("Brazil", 2),
                without_file("Chernobyl", 3),
            ]);
            let mut metadata = metadata(vec![
                tmdb_movie(1, "Andor"),
                tmdb_movie(2, "Brazil"),
                tmdb_movie(3, "Chernobyl"),
            ]);
            let mut store = FakeMovieMigrationStore::default();
            setup(&mut radarr, &mut metadata, &mut store);

            let result = migrate(&radarr, &metadata, &store);

            assert_eq!(
                result.map_err(|e| e.to_string()),
                Err(want.to_string()),
                "row {label}: error"
            );
            let ids: Vec<u32> = stored(&store).into_iter().map(|(id, _)| id).collect();
            assert_eq!(ids, want_stored, "row {label}: stored ids");
            assert_eq!(
                calls(&metadata),
                want_calls,
                "row {label}: stopped at the failure"
            );
        }
    }
}
