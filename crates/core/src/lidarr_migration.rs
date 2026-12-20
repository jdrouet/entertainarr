//! The lidarr Migration: lidarr's Artists and the Album files it has on disk.

use crate::{
    Artist, Error, MigrationRequest, MusicBrainzId, MusicMetadata, NotMigrated, Principal,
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

/// What a lidarr Migration did; `not_migrated` is ordered by name, then reason.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LidarrMigrationReport {
    pub migrated: usize,
    pub not_migrated: Vec<(String, NotMigrated)>,
}

/// Turns the Admin's lidarr artists into Artist Subscriptions.
#[derive(Debug)]
pub struct LidarrMigration<M, S, K> {
    metadata: M,
    store: S,
    source: K,
}

impl<M: MusicMetadata, S: LidarrMigrationStore, K: LidarrSource> LidarrMigration<M, S, K> {
    #[must_use]
    pub fn new(metadata: M, store: S, source: K) -> Self {
        Self {
            metadata,
            store,
            source,
        }
    }

    /// Subscribes to each lidarr artist whose `MusicBrainz` id finds a `MusicBrainz` Artist, under
    /// the id `MusicBrainz` gives now, one Artist at a time.
    ///
    /// # Errors
    /// The first lidarr, metadata or store error, keeping earlier Artists.
    pub async fn run(
        &self,
        _by: &Principal,
        request: &MigrationRequest<'_>,
    ) -> Result<LidarrMigrationReport, Error> {
        let mut report = LidarrMigrationReport::default();
        for artist in self.source.artists(request.url, request.api_key).await? {
            let Some(id) = artist.id else {
                report
                    .not_migrated
                    .push((artist.name, NotMigrated::NoMusicBrainzArtist));
                continue;
            };
            let Some(found) = self.metadata.artist(&id).await? else {
                report
                    .not_migrated
                    .push((artist.name, NotMigrated::NoMusicBrainzArtist));
                continue;
            };
            self.store.migrate_artist(&found, &[]).await?;
            report.migrated += 1;
        }
        report.not_migrated.sort();
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::{FakeArtistMigrationStore, FakeLidarr, FakeMusicMetadata, admin};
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
        block_on(
            LidarrMigration::new(music.clone(), store.clone(), lidarr.clone())
                .run(&admin(), &REQUEST),
        )
    }

    fn stored(store: &FakeArtistMigrationStore) -> Vec<(MusicBrainzId, Vec<MusicBrainzId>)> {
        store.migrated.lock().expect("lock").clone()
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
    fn a_failure_stops_the_lidarr_migration_and_keeps_earlier_artists() {
        type Setup = fn(&mut FakeLidarr, &mut FakeMusicMetadata, &mut FakeArtistMigrationStore);
        type Row = (&'static str, Error, Vec<u32>, Vec<u32>, Setup);
        let rows: [Row; 3] = [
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
}
