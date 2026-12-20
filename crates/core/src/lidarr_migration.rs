//! The lidarr Migration: lidarr's Artists and the Album files it has on disk.

use std::path::{Path, PathBuf};

use crate::{
    Artist, ArtistStore, Error, MigrationRequest, MusicBrainzId, MusicMetadata, NotMigrated,
    PathMapping, Principal, library_file,
};

/// A lidarr album with track files; a file's path is `None` when lidarr gives none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LidarrAlbum {
    pub title: String,
    /// `None` when lidarr gives no id or one that is not a UUID.
    pub id: Option<MusicBrainzId>,
    pub files: Vec<Option<String>>,
}

/// A lidarr artist and its albums that have track files, in lidarr's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LidarrArtist {
    pub name: String,
    /// `None` when lidarr gives no id or one that is not a UUID.
    pub id: Option<MusicBrainzId>,
    pub albums: Vec<LidarrAlbum>,
}

/// Port to a running lidarr, reached with the credentials of one run.
pub trait LidarrSource: Send + Sync + 'static {
    /// Every artist in lidarr's order, each with its albums that have track files.
    ///
    /// # Errors
    /// [`Error::InvalidLidarr`], [`Error::LidarrRefused`] or [`Error::Lidarr`].
    fn artists(
        &self,
        url: &str,
        api_key: &str,
    ) -> impl Future<Output = Result<Vec<LidarrArtist>, Error>> + Send;
}

/// Port to the store a lidarr Migration writes to.
pub trait LidarrMigrationStore: Send + Sync + 'static {
    /// Atomically subscribes to `artist` unless an Artist with its id is stored, covers its
    /// Albums as `cover_albums` does, and puts each Album of `folders` that this Artist covers
    /// in the Library at that folder unless it is there already, keeping its claim.
    ///
    /// # Errors
    /// Returns [`Error::Store`], with nothing changed, if the store cannot be written.
    fn migrate_artist(
        &self,
        artist: &Artist,
        folders: &[(MusicBrainzId, String)],
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

/// What a lidarr Migration did. Both lists are ordered by name or title, then their other part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LidarrMigrationReport {
    pub migrated: usize,
    pub not_migrated: Vec<(String, NotMigrated)>,
    /// Per migrated Artist, its lidarr albums with files that match none of its Albums, by title.
    pub unmatched: Vec<(String, Vec<String>)>,
}

/// Turns the Admin's lidarr artists into Artist Subscriptions.
#[derive(Debug)]
pub struct LidarrMigration<M, S, K> {
    metadata: M,
    store: S,
    source: K,
    library: PathBuf,
}

impl<M: MusicMetadata, S: ArtistStore + LidarrMigrationStore, K: LidarrSource>
    LidarrMigration<M, S, K>
{
    /// `library` is `library.music`: every Album folder must be strictly inside it.
    #[must_use]
    pub fn new(metadata: M, store: S, source: K, library: PathBuf) -> Self {
        Self {
            metadata,
            store,
            source,
            library,
        }
    }

    /// Subscribes to each lidarr artist whose `MusicBrainz` id finds a `MusicBrainz` Artist, under
    /// the id `MusicBrainz` gives now, one Artist at a time.
    ///
    /// An Artist already subscribed is not looked up again; its stored Albums are used.
    ///
    /// # Errors
    /// `Forbidden` for a User, then `PathMapping`, then `InvalidLidarr` for a blank URL or key,
    /// all before lidarr is called. Else the first lidarr, metadata or store error, keeping
    /// earlier Artists.
    pub async fn run(
        &self,
        by: &Principal,
        request: &MigrationRequest<'_>,
    ) -> Result<LidarrMigrationReport, Error> {
        by.authorize_admin()?;
        let mapping = PathMapping::parse(request.from, request.to)?;
        if request.url.trim().is_empty() || request.api_key.trim().is_empty() {
            return Err(Error::InvalidLidarr);
        }
        let mut report = LidarrMigrationReport::default();
        let artists = self.source.artists(request.url, request.api_key).await?;
        let subscribed = self.store.artists().await?;
        for artist in artists {
            let Some(id) = artist.id else {
                report
                    .not_migrated
                    .push((artist.name, NotMigrated::NoMusicBrainzArtist));
                continue;
            };
            let folders: Option<Vec<String>> = artist
                .albums
                .iter()
                .map(|a| album_folder(&a.files, mapping.as_ref(), &self.library))
                .collect();
            let Some(folders) = folders else {
                report
                    .not_migrated
                    .push((artist.name, NotMigrated::OutsideLibrary));
                continue;
            };
            let found = match subscribed.iter().find(|s| s.id == id) {
                Some(summary) => Some(Artist {
                    summary: summary.clone(),
                    albums: self
                        .store
                        .albums(&id)
                        .await?
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(album, _)| album)
                        .collect(),
                }),
                None => self.metadata.artist(&id).await?,
            };
            let Some(found) = found else {
                report
                    .not_migrated
                    .push((artist.name, NotMigrated::NoMusicBrainzArtist));
                continue;
            };
            let mut placed = Vec::new();
            let mut unmatched = Vec::new();
            for (album, folder) in artist.albums.into_iter().zip(folders) {
                match album.id {
                    Some(album_id) if found.albums.iter().any(|a| a.id == album_id) => {
                        placed.push((album_id, folder));
                    }
                    _ => unmatched.push(album.title),
                }
            }
            self.store.migrate_artist(&found, &placed).await?;
            report.migrated += 1;
            if !unmatched.is_empty() {
                unmatched.sort();
                report.unmatched.push((artist.name, unmatched));
            }
        }
        report.not_migrated.sort();
        report.unmatched.sort();
        Ok(report)
    }
}

/// The deepest folder holding every file, each mapped into `library`; `None` if a file has no
/// path or maps outside it, or that folder is not strictly inside it.
fn album_folder(
    files: &[Option<String>],
    mapping: Option<&PathMapping>,
    library: &Path,
) -> Option<String> {
    let mut folder: Option<PathBuf> = None;
    for file in files {
        let mapped = PathBuf::from(library_file(file.as_deref()?, mapping, library)?);
        let parent = mapped.parent()?;
        let mut common = folder.unwrap_or_else(|| parent.to_path_buf());
        while !parent.starts_with(&common) {
            common.pop();
        }
        folder = Some(common);
    }
    library_file(folder?.to_str()?, None, library)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::{FakeArtistMigrationStore, FakeLidarr, FakeMusicMetadata, admin, alice};
    use crate::{Album, ArtistSummary, block_on};

    #[test]
    fn lidarr_error_messages_are_fixed() {
        assert_eq!(
            Error::InvalidLidarr.to_string(),
            "lidarr needs an http(s) URL with a host and an API key"
        );
        assert_eq!(
            Error::LidarrRefused.to_string(),
            "lidarr refused the API key"
        );
        assert_eq!(Error::Lidarr.to_string(), "lidarr failed");
    }

    const REQUEST: MigrationRequest<'static> = MigrationRequest {
        url: "http://lidarr.local",
        api_key: "key",
        from: "",
        to: "",
    };

    fn mb(n: u32) -> MusicBrainzId {
        MusicBrainzId::parse(&format!("00000000-0000-4000-8000-{n:012}")).expect("id")
    }

    const MAPPED: MigrationRequest<'static> = MigrationRequest {
        from: "/lidarr",
        to: "/",
        ..REQUEST
    };

    const RIG_LIBRARY: &str = "/music";

    fn album(title: &str, id: Option<u32>, files: &[Option<&str>]) -> LidarrAlbum {
        LidarrAlbum {
            title: title.to_owned(),
            id: id.map(mb),
            files: files.iter().map(|f| f.map(str::to_owned)).collect(),
        }
    }

    fn lidarr_with(artists: Vec<(&str, Option<u32>, Vec<LidarrAlbum>)>) -> FakeLidarr {
        FakeLidarr {
            artists: artists
                .into_iter()
                .map(|(name, id, albums)| LidarrArtist {
                    name: name.to_owned(),
                    id: id.map(mb),
                    albums,
                })
                .collect(),
            ..FakeLidarr::default()
        }
    }

    fn lidarr(artists: &[(&str, Option<u32>)]) -> FakeLidarr {
        FakeLidarr {
            artists: artists
                .iter()
                .map(|&(name, id)| LidarrArtist {
                    name: name.to_owned(),
                    id: id.map(mb),
                    albums: vec![],
                })
                .collect(),
            ..FakeLidarr::default()
        }
    }

    /// Each lookup id finds the Artist with id `n`, name and Album ids.
    fn music(artists: &[(u32, u32, &str, &[u32])]) -> FakeMusicMetadata {
        FakeMusicMetadata {
            artists: artists
                .iter()
                .map(|&(asked, n, name, albums)| {
                    let artist = Artist {
                        summary: ArtistSummary {
                            id: mb(n),
                            name: name.to_owned(),
                            kind: None,
                            country: None,
                            disambiguation: None,
                        },
                        albums: albums
                            .iter()
                            .map(|&a| Album {
                                id: mb(a),
                                title: format!("Album {a}"),
                                year: None,
                            })
                            .collect(),
                    };
                    (mb(asked), artist)
                })
                .collect(),
            ..FakeMusicMetadata::default()
        }
    }

    fn migrate(
        lidarr: &FakeLidarr,
        music: &FakeMusicMetadata,
        store: &FakeArtistMigrationStore,
    ) -> Result<LidarrMigrationReport, Error> {
        migrate_as(&admin(), &REQUEST, lidarr, music, store)
    }

    fn migrate_as(
        by: &Principal,
        request: &MigrationRequest<'_>,
        lidarr: &FakeLidarr,
        music: &FakeMusicMetadata,
        store: &FakeArtistMigrationStore,
    ) -> Result<LidarrMigrationReport, Error> {
        block_on(
            LidarrMigration::new(
                music.clone(),
                store.clone(),
                lidarr.clone(),
                PathBuf::from(RIG_LIBRARY),
            )
            .run(by, request),
        )
    }

    fn andor_rig(
        by: &Principal,
        request: &MigrationRequest<'_>,
    ) -> (
        Result<LidarrMigrationReport, Error>,
        FakeLidarr,
        FakeArtistMigrationStore,
    ) {
        let lidarr = lidarr(&[("Andor", Some(1))]);
        let music = music(&[(1, 1, "Andor", &[11])]);
        let store = FakeArtistMigrationStore::default();
        let result = migrate_as(by, request, &lidarr, &music, &store);
        (result, lidarr, store)
    }

    fn stored(store: &FakeArtistMigrationStore) -> Vec<(MusicBrainzId, Vec<MusicBrainzId>)> {
        let migrated = store.migrated.lock().expect("lock");
        migrated
            .iter()
            .map(|(id, albums, _)| (id.clone(), albums.clone()))
            .collect()
    }

    fn folders(n: u32, path: &str) -> (MusicBrainzId, String) {
        (mb(n), path.to_owned())
    }

    fn stored_folders(store: &FakeArtistMigrationStore) -> Vec<Vec<(MusicBrainzId, String)>> {
        let migrated = store.migrated.lock().expect("lock");
        migrated
            .iter()
            .map(|(.., folders)| folders.clone())
            .collect()
    }

    fn requests(lidarr: &FakeLidarr) -> Vec<(String, String)> {
        lidarr.requests.lock().expect("lock").clone()
    }

    fn asked(music: &FakeMusicMetadata) -> Vec<MusicBrainzId> {
        music.asked.lock().expect("lock").clone()
    }

    #[test]
    fn each_lidarr_artist_becomes_an_artist_subscription() {
        let lidarr = lidarr(&[("Zulu", Some(2)), ("Alpha", Some(1))]);
        let music = music(&[(1, 1, "Alpha", &[11]), (2, 9, "Zulu", &[91, 92])]);
        let store = FakeArtistMigrationStore::default();

        let report = migrate(&lidarr, &music, &store);

        assert_eq!(
            report.expect("run"),
            LidarrMigrationReport {
                migrated: 2,
                not_migrated: vec![],
                unmatched: vec![],
            }
        );
        assert_eq!(
            stored(&store),
            [(mb(9), vec![mb(91), mb(92)]), (mb(1), vec![mb(11)])],
            "stored under MusicBrainz's current id, in lidarr's order"
        );
        assert_eq!(asked(&music), [mb(2), mb(1)]);
        assert_eq!(
            *lidarr.requests.lock().expect("lock"),
            [("http://lidarr.local".to_owned(), "key".to_owned())]
        );
    }

    #[test]
    fn artist_without_a_musicbrainz_artist_is_listed_and_not_stored() {
        let lidarr = lidarr(&[("Zorro", None), ("Mystery", Some(99)), ("Andor", Some(1))]);
        let music = music(&[(1, 1, "Andor", &[11])]);
        let store = FakeArtistMigrationStore::default();

        let report = migrate(&lidarr, &music, &store).expect("run");

        assert_eq!(
            report.not_migrated,
            [
                ("Mystery".to_owned(), NotMigrated::NoMusicBrainzArtist),
                ("Zorro".to_owned(), NotMigrated::NoMusicBrainzArtist),
            ]
        );
        assert_eq!(report.migrated, 1);
        assert_eq!(stored(&store), [(mb(1), vec![mb(11)])]);
        assert_eq!(asked(&music), [mb(99), mb(1)], "Zorro is not looked up");
    }

    #[test]
    fn a_subscribed_artist_is_not_asked_again() {
        let lidarr = lidarr_with(vec![
            (
                "Abba",
                Some(1),
                vec![album("A", Some(11), &[Some("/music/Abba/A/1.flac")])],
            ),
            ("Zed", Some(2), vec![]),
        ]);
        let music = music(&[(1, 1, "Abba", &[]), (2, 2, "Zed", &[21])]);
        let album = |n: u32, title: &str| Album {
            id: mb(n),
            title: title.to_owned(),
            year: None,
        };
        let store = FakeArtistMigrationStore {
            subscribed: vec![Artist {
                summary: ArtistSummary {
                    id: mb(1),
                    name: "ABBA".to_owned(),
                    kind: None,
                    country: None,
                    disambiguation: None,
                },
                albums: vec![album(11, "A"), album(12, "B")],
            }],
            ..FakeArtistMigrationStore::default()
        };

        let report = migrate(&lidarr, &music, &store).expect("run");

        assert_eq!(
            report,
            LidarrMigrationReport {
                migrated: 2,
                not_migrated: vec![],
                unmatched: vec![],
            }
        );
        assert_eq!(asked(&music), [mb(2)], "the subscribed Artist is not asked");
        assert_eq!(
            stored(&store),
            [(mb(1), vec![mb(11), mb(12)]), (mb(2), vec![mb(21)])]
        );
        assert_eq!(
            stored_folders(&store),
            [vec![folders(11, "/music/Abba/A")], vec![]]
        );
    }

    #[test]
    fn a_failure_stops_the_lidarr_migration_and_keeps_earlier_artists() {
        type Setup = fn(&mut FakeLidarr, &mut FakeMusicMetadata, &mut FakeArtistMigrationStore);
        type Row = (&'static str, Error, Vec<u32>, Vec<u32>, Setup);
        let rows: [Row; 5] = [
            ("lidarr", Error::Lidarr, vec![], vec![], |l, _, _| {
                l.fail = true;
            }),
            (
                "metadata",
                Error::Metadata,
                vec![1],
                vec![1, 2],
                |_, m, _| {
                    m.failing = vec![mb(2)];
                },
            ),
            ("store", Error::Store, vec![1], vec![1, 2], |_, _, s| {
                s.fail_id = Some(mb(2));
            }),
            ("store artists", Error::Store, vec![], vec![], |_, _, s| {
                s.fail_artists = true;
            }),
            ("store albums", Error::Store, vec![1], vec![1], |_, _, s| {
                s.subscribed = vec![Artist {
                    summary: ArtistSummary {
                        id: mb(2),
                        name: "Brazil".to_owned(),
                        kind: None,
                        country: None,
                        disambiguation: None,
                    },
                    albums: vec![],
                }];
                s.fail_albums = true;
            }),
        ];
        for (label, want, want_stored, want_asked, setup) in rows {
            let mut lidarr = lidarr(&[
                ("Andor", Some(1)),
                ("Brazil", Some(2)),
                ("Chernobyl", Some(3)),
            ]);
            let mut music = music(&[
                (1, 1, "Andor", &[]),
                (2, 2, "Brazil", &[]),
                (3, 3, "Chernobyl", &[]),
            ]);
            let mut store = FakeArtistMigrationStore::default();
            setup(&mut lidarr, &mut music, &mut store);

            let result = migrate(&lidarr, &music, &store);

            assert_eq!(
                result.map_err(|e| e.to_string()),
                Err(want.to_string()),
                "row {label}: error"
            );
            let ids: Vec<_> = stored(&store).into_iter().map(|(id, _)| id).collect();
            let want_stored: Vec<_> = want_stored.into_iter().map(mb).collect();
            assert_eq!(ids, want_stored, "row {label}: stored ids");
            let want_asked: Vec<_> = want_asked.into_iter().map(mb).collect();
            assert_eq!(
                asked(&music),
                want_asked,
                "row {label}: stopped at the failure"
            );
        }
    }

    #[test]
    fn album_files_put_their_albums_in_the_library_at_their_folder() {
        let lidarr = lidarr_with(vec![(
            "Artist",
            Some(1),
            vec![
                album(
                    "A",
                    Some(11),
                    &[Some("/music/X/A/01.flac"), Some("/music/X/A/02.flac")],
                ),
                album(
                    "B",
                    Some(12),
                    &[Some("/music/X/B/CD1/1.flac"), Some("/music/X/B/CD2/1.flac")],
                ),
                album("C", Some(13), &[Some("/music/./X//C/1.flac")]),
            ],
        )]);
        let music = music(&[(1, 1, "Artist", &[11, 12, 13])]);
        let store = FakeArtistMigrationStore::default();

        let report = migrate(&lidarr, &music, &store).expect("run");

        assert_eq!(
            stored_folders(&store),
            [vec![
                folders(11, "/music/X/A"),
                folders(12, "/music/X/B"),
                folders(13, "/music/X/C"),
            ]]
        );
        assert_eq!(report.migrated, 1);
    }

    #[test]
    fn artist_with_a_file_outside_the_library_is_listed_without_a_lookup() {
        let rows: [Vec<Option<&str>>; 5] = [
            vec![Some("/other/a.flac")],
            vec![Some("/music/../other/a.flac")],
            vec![None],
            vec![Some("/music/X/a.flac"), Some("/music/Y/b.flac")],
            vec![Some("/music/X/a.flac"), None],
        ];
        let names = [
            ("Out0", "Good0"),
            ("Out1", "Good1"),
            ("Out2", "Good2"),
            ("Out3", "Good3"),
            ("Out4", "Good4"),
        ];
        let mut artists = vec![];
        let mut known = vec![];
        for (n, ((out, good), files)) in (1..).zip(names.into_iter().zip(&rows)) {
            artists.push((out, Some(100 + n), vec![album("Out", None, files)]));
            artists.push((good, Some(n), vec![]));
            known.push((100 + n, 100 + n, out, &[][..]));
            known.push((n, n, good, &[][..]));
        }
        artists.push((
            "Decoy",
            Some(50),
            vec![album("D", Some(1050), &[Some("/music/X/1.flac")])],
        ));
        known.push((50, 50, "Decoy", &[1050][..]));
        let lidarr = lidarr_with(artists);
        let music = music(&known);
        let store = FakeArtistMigrationStore::default();

        let report = migrate(&lidarr, &music, &store).expect("run");

        let want: Vec<_> = (0..5)
            .map(|i| (format!("Out{i}"), NotMigrated::OutsideLibrary))
            .collect();
        assert_eq!(report.not_migrated, want);
        assert_eq!(report.migrated, 6);
        let ids: Vec<_> = stored(&store).into_iter().map(|(id, _)| id).collect();
        assert_eq!(
            ids,
            [mb(1), mb(2), mb(3), mb(4), mb(5), mb(50)],
            "each Out artist is followed by one that is stored"
        );
        assert_eq!(
            stored_folders(&store).last(),
            Some(&vec![folders(1050, "/music/X")]),
            "a file directly in a folder inside the library is the decoy"
        );
        assert_eq!(
            asked(&music),
            [mb(1), mb(2), mb(3), mb(4), mb(5), mb(50)],
            "no Out artist is looked up"
        );
    }

    #[test]
    fn albums_that_match_no_album_are_listed_by_artist() {
        let lidarr = lidarr_with(vec![
            (
                "Zed",
                Some(2),
                vec![
                    album("No Id", None, &[Some("/music/Zed/No Id/1.flac")]),
                    album("Live", Some(77), &[Some("/music/Zed/Live/1.flac")]),
                    album("Real", Some(21), &[Some("/music/Zed/Real/1.flac")]),
                ],
            ),
            (
                "Abba",
                Some(1),
                vec![album("EP", Some(78), &[Some("/music/Abba/EP/1.flac")])],
            ),
        ]);
        let music = music(&[(1, 1, "Abba", &[]), (2, 2, "Zed", &[21])]);
        let store = FakeArtistMigrationStore::default();

        let report = migrate(&lidarr, &music, &store).expect("run");

        assert_eq!(
            report.unmatched,
            [
                ("Abba".to_owned(), vec!["EP".to_owned()]),
                (
                    "Zed".to_owned(),
                    vec!["Live".to_owned(), "No Id".to_owned()]
                ),
            ]
        );
        assert_eq!(report.migrated, 2);
        assert_eq!(
            stored_folders(&store),
            [vec![folders(21, "/music/Zed/Real")], vec![]],
            "only the matched Album gets a folder"
        );
    }

    #[test]
    fn album_folders_follow_the_path_mapping() {
        let lidarr = lidarr_with(vec![
            (
                "Mapped",
                Some(1),
                vec![album("A", Some(11), &[Some("/lidarr/music/X/A/1.flac")])],
            ),
            (
                "Unmapped",
                Some(2),
                vec![album("B", Some(21), &[Some("/music/X/B/1.flac")])],
            ),
            (
                "Elsewhere",
                Some(3),
                vec![album("C", Some(31), &[Some("/lidarr/other/1.flac")])],
            ),
        ]);
        let music = music(&[
            (1, 1, "Mapped", &[11]),
            (2, 2, "Unmapped", &[21]),
            (3, 3, "Elsewhere", &[31]),
        ]);
        let store = FakeArtistMigrationStore::default();

        let report = migrate_as(&admin(), &MAPPED, &lidarr, &music, &store).expect("run");

        assert_eq!(
            report.not_migrated,
            [
                ("Elsewhere".to_owned(), NotMigrated::OutsideLibrary),
                ("Unmapped".to_owned(), NotMigrated::OutsideLibrary),
            ]
        );
        assert_eq!(stored_folders(&store), [vec![folders(11, "/music/X/A")]]);
    }

    #[test]
    fn user_cannot_run_the_lidarr_migration() {
        let (result, lidarr, store) = andor_rig(&alice(), &REQUEST);
        assert!(
            matches!(result, Err(Error::Forbidden)),
            "a User is forbidden"
        );
        assert!(
            requests(&lidarr).is_empty(),
            "lidarr is not called for alice"
        );
        assert!(stored(&store).is_empty(), "nothing is stored for alice");

        let (result, _, store) = andor_rig(&admin(), &REQUEST);
        assert_eq!(result.expect("an Admin runs it").migrated, 1, "admin");
        assert_eq!(stored(&store).len(), 1, "admin stores the Artist");
    }

    #[test]
    fn blank_url_or_key_or_a_bad_mapping_is_refused_before_lidarr_is_called() {
        let request = |url, api_key, from, to| MigrationRequest {
            url,
            api_key,
            from,
            to,
        };
        let (url, key) = (REQUEST.url, REQUEST.api_key);
        let rows = [
            (request("", key, "", ""), Error::InvalidLidarr),
            (request("  ", key, "", ""), Error::InvalidLidarr),
            (request(url, "", "", ""), Error::InvalidLidarr),
            (request(url, " ", "", ""), Error::InvalidLidarr),
            (request(url, key, "/music", ""), Error::PathMapping),
            (request(url, key, "music", "/"), Error::PathMapping),
            (request(url, key, "/lidarr/..", "/"), Error::PathMapping),
            (request(url, key, " /lidarr", "/"), Error::PathMapping),
            (request("", key, "/music", ""), Error::PathMapping),
        ];
        for (request, want) in rows {
            let (result, lidarr, store) = andor_rig(&admin(), &request);

            assert_eq!(
                result.map_err(|e| e.to_string()),
                Err(want.to_string()),
                "{request:?}"
            );
            assert!(requests(&lidarr).is_empty(), "{request:?}");
            assert!(stored(&store).is_empty(), "{request:?}");
        }

        let (result, ..) = andor_rig(&alice(), &request("", key, "", ""));
        assert!(matches!(result, Err(Error::Forbidden)));

        let (result, _, store) = andor_rig(&admin(), &request(url, key, "  ", "  "));
        assert_eq!(result.expect("blank mapping is no mapping").migrated, 1);
        assert_eq!(stored(&store).len(), 1);
    }
}
