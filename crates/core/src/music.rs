//! Artists and their Albums, from `MusicBrainz`.

use crate::downloads::{DownloadKey, record_failure, send_release};
use crate::imports::{ImportError, completed, library_message};
use crate::{
    AirDate, AlbumName, AlbumQuery, AlbumRules, CountryCode, Error, Indexer, InfoHash, LastSearch,
    Library, LibraryPath, Pause, SearchOutcome, TagReader, TorrentClient, album_tracks, cover_art,
    track_stems,
};

const ID_LEN: usize = 36;
const HYPHENS: [usize; 4] = [8, 13, 18, 23];

/// A `MusicBrainz` id: a UUID, stored lowercase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicBrainzId(String);

impl MusicBrainzId {
    /// Returns `None` unless `s` is a hyphenated UUID of hex digits.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let valid = s.len() == ID_LEN
            && s.bytes().enumerate().all(|(i, b)| {
                if HYPHENS.contains(&i) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            });
        valid.then(|| Self(s.to_ascii_lowercase()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What an Artist search lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistSummary {
    pub id: MusicBrainzId,
    pub name: String,
    /// `MusicBrainz`'s artist type: Person, Group, Orchestra…
    pub kind: Option<String>,
    pub country: Option<CountryCode>,
    /// `MusicBrainz`'s free-text comment that tells same-named Artists apart.
    pub disambiguation: Option<String>,
}

/// An Artist's release group with primary type Album and no secondary type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Album {
    pub id: MusicBrainzId,
    pub title: String,
    /// Year of its first release, if the source knows it.
    pub year: Option<u16>,
}

/// Where an Album stands: Wanted, with the error of its last failed Import, or in the Library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlbumState {
    /// Wanted, with the stored error of its last failed Import, if there was one.
    Wanted { import_error: Option<String> },
    /// In the Library; `needs_check` if its track count matches no `MusicBrainz` release.
    InLibrary { needs_check: bool },
}

/// An Artist and their Albums, in the source's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artist {
    pub summary: ArtistSummary,
    pub albums: Vec<Album>,
}

/// Port to the source of Artist and Album data (ADR-0005).
pub trait MusicMetadata: Send + Sync + 'static {
    /// The query arrives trimmed and non-empty. No match is `Ok` with an empty list.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn search_artists(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Vec<ArtistSummary>, Error>> + Send;

    /// `Ok(None)` if the source has no Artist with this id. The returned Artist carries the
    /// source's current id, which differs from `id` when the Artist was merged.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn artist(
        &self,
        id: &MusicBrainzId,
    ) -> impl Future<Output = Result<Option<Artist>, Error>> + Send;

    /// One track total per release of the Album's release group, in source order: each total adds
    /// up the release's media. An Album the source does not know gives an empty list.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn track_counts(
        &self,
        album: &MusicBrainzId,
    ) -> impl Future<Output = Result<Vec<u32>, Error>> + Send;
}

/// Port to where Artist Subscriptions and their Albums are kept.
pub trait ArtistStore: Send + Sync + 'static {
    /// In one transaction, stores the Artist under `artist.summary.id` and records each of its
    /// Albums as covered by it, with the same rules as `cover_albums`. `false`, nothing
    /// changed, if an Artist with that id is stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written; nothing is stored then.
    fn insert_artist(&self, artist: &Artist) -> impl Future<Output = Result<bool, Error>> + Send;

    /// In one transaction, records each of `albums` as covered by the stored Artist `id`. A new
    /// Album is Wanted; a stored one, even one another Artist covers, takes the given title and
    /// year and keeps its Library state. Albums it already covers and `albums` omits stay
    /// covered. An id repeated in `albums` is stored once, with its last title and year.
    /// `false`, nothing changed, if the Artist is not stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written; nothing is stored then.
    fn cover_albums(
        &self,
        id: &MusicBrainzId,
        albums: &[Album],
    ) -> impl Future<Output = Result<bool, Error>> + Send;

    /// Each stored Artist, ordered by name, then id.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn artists(&self) -> impl Future<Output = Result<Vec<ArtistSummary>, Error>> + Send;

    /// The Albums the stored Artist `id` covers, each with its state, by year with unknown
    /// years last, then title, then id. `None` if the Artist is not stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn albums(
        &self,
        id: &MusicBrainzId,
    ) -> impl Future<Output = Result<Option<Vec<(Album, AlbumState)>>, Error>> + Send;
}

/// Port to the download state of Albums.
pub trait AlbumStore: Send + Sync + 'static {
    /// The Albums not in the Library that a stored Artist covers, each with its first
    /// covering Artist's name, by name then id. Ordered by that Artist's name and id, then
    /// year with unknown years last, then title, then id.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn wanted_albums(&self) -> impl Future<Output = Result<Vec<(Album, String)>, Error>> + Send;
    /// Each Album's last search, in no set order; never-searched Albums are absent.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn album_searches(
        &self,
    ) -> impl Future<Output = Result<Vec<(MusicBrainzId, LastSearch)>, Error>> + Send;
    /// Records a `NotFound` or `Failed` search. A claimed Album and an unknown one are left
    /// as they were, with `Ok`.
    ///
    /// # Errors
    /// `Store` for a `Sent` outcome, because only a claim sets a hash, or if the store fails.
    fn record_album_search(
        &self,
        id: &MusicBrainzId,
        search: &LastSearch,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Atomically claims the Album under `hash`; `true` only for the one caller that finds it
    /// unclaimed. Of concurrent claims, exactly one wins. `false` for a claimed or unknown Album.
    /// A won claim records `Sent(hash)` at `at`, with no import error.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn claim_album_download(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Gives up a claim after a failed add: if the Album is claimed under `hash` and not in the
    /// Library, clears the claim and its import error and records a `Failed` search at `at`. Any
    /// other Album is left as it was.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn release_album_download(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    /// Puts the Album in the Library with `needs_check` and clears its import error, only if it
    /// is claimed under `hash` and not in the Library yet; `true` only then. Otherwise `false`,
    /// nothing changed. The hash stays, so the Album is never searched again.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn mark_album_imported(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        needs_check: bool,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Stores `error` on the Album only if it is claimed under `hash` and not in the Library.
    /// Any other Album is left as it was, with `Ok`.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn record_album_import_failure(
        &self,
        id: &MusicBrainzId,
        hash: &InfoHash,
        error: &str,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

#[derive(Clone, Copy)]
struct AlbumKey<'a>(&'a MusicBrainzId);

impl<S: AlbumStore> DownloadKey<S> for AlbumKey<'_> {
    fn record(
        self,
        store: &S,
        search: &LastSearch,
    ) -> impl Future<Output = Result<(), Error>> + Send {
        store.record_album_search(self.0, search)
    }

    fn claim(
        self,
        store: &S,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<bool, Error>> + Send {
        store.claim_album_download(self.0, hash, at)
    }

    fn release(
        self,
        store: &S,
        hash: &InfoHash,
        at: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send {
        store.release_album_download(self.0, hash, at)
    }
}

/// Finds and sends Releases for Wanted Albums.
#[derive(Debug)]
pub struct AlbumDownloads<S, I, C> {
    store: S,
    indexer: I,
    client: C,
    rules: AlbumRules,
    now: fn() -> i64,
}

impl<S: AlbumStore, I: Indexer, C: TorrentClient> AlbumDownloads<S, I, C> {
    /// `now` supplies the unix time in seconds.
    #[must_use]
    pub fn new(store: S, indexer: I, client: C, rules: AlbumRules, now: fn() -> i64) -> Self {
        Self {
            store,
            indexer,
            client,
            rules,
            now,
        }
    }

    /// Searches each Wanted Album with a known year not after this year and no sent Release
    /// (`NotFound` and `Failed` retried), awaiting `pause` after each search. An indexer
    /// failure is recorded as `Failed` for that Album.
    ///
    /// # Errors
    /// A store error, or `Clock` if the clock is out of range.
    pub async fn search_wanted<P: Pause>(&self, pause: &P) -> Result<(), Error> {
        let this_year = AirDate::from_unix_secs((self.now)())
            .ok_or(Error::Clock)?
            .year();
        let searches = self.store.album_searches().await?;
        for (album, artist) in self.store.wanted_albums().await? {
            let sent = searches.iter().any(|(id, last)| {
                *id == album.id && matches!(last.outcome, SearchOutcome::Sent(_))
            });
            if sent || album.year.is_none_or(|year| year > this_year) {
                continue;
            }
            self.send(&album, &artist).await?;
            pause.pause().await;
        }
        Ok(())
    }

    async fn send(&self, album: &Album, artist: &str) -> Result<(), Error> {
        let key = AlbumKey(&album.id);
        let releases;
        let release = match AlbumName::new(artist, &album.title) {
            Some(name) => {
                let query = AlbumQuery {
                    album: &album.id,
                    artist,
                    title: &album.title,
                };
                let Ok(found) = self.indexer.search_album(&query).await else {
                    return record_failure(&self.store, self.now, key).await;
                };
                releases = found;
                self.rules.choose(&name, &releases)
            }
            None => None,
        };
        send_release(
            &self.store,
            &self.indexer,
            &self.client,
            self.now,
            key,
            release,
        )
        .await
        .map(|_| ())
    }
}

/// Copies the tracks and cover of each completed Album download into the Library.
#[derive(Debug)]
pub struct AlbumImports<S, C, L, T, M> {
    store: S,
    client: C,
    library: L,
    tags: T,
    metadata: M,
}

impl<S: AlbumStore, C: TorrentClient, L: Library, T: TagReader, M: MusicMetadata>
    AlbumImports<S, C, L, T, M>
{
    #[must_use]
    pub fn new(store: S, client: C, library: L, tags: T, metadata: M) -> Self {
        Self {
            store,
            client,
            library,
            tags,
            metadata,
        }
    }

    /// One pass over the Wanted Albums with a sent download. An import that fails keeps the
    /// Album Wanted and claimed with its error, and the next pass copies every file again. An
    /// Album whose track count matches no release is imported as Needs check.
    ///
    /// # Errors
    /// Returns an error if the store or the torrent client's progress call fails.
    pub async fn run(&self) -> Result<(), Error> {
        let searches = self.store.album_searches().await?;
        let candidates: Vec<_> = self
            .store
            .wanted_albums()
            .await?
            .into_iter()
            .filter_map(|(album, artist)| {
                let hash = searches.iter().find_map(|(id, last)| match &last.outcome {
                    SearchOutcome::Sent(hash) if *id == album.id => Some(hash.clone()),
                    _ => None,
                })?;
                Some((album, artist, hash))
            })
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        let hashes: Vec<_> = candidates.iter().map(|(_, _, hash)| hash.clone()).collect();
        let progress = self.client.progress(&hashes).await?;
        for (album, artist, hash) in &candidates {
            if !completed(&progress, hash) {
                continue;
            }
            let (store, id) = (&self.store, &album.id);
            match self.import(album, artist, hash).await {
                Ok(needs_check) => {
                    store.mark_album_imported(id, hash, needs_check).await?;
                }
                Err(error) => {
                    let text = error.stored();
                    store.record_album_import_failure(id, hash, &text).await?;
                }
            }
        }
        Ok(())
    }

    async fn import(
        &self,
        album: &Album,
        artist: &str,
        hash: &InfoHash,
    ) -> Result<bool, ImportError> {
        let files = self
            .client
            .files(hash)
            .await
            .map_err(|_| ImportError::Files)?;
        let tracks = album_tracks(&files);
        if tracks.is_empty() {
            return Err(ImportError::NoAudio);
        }
        let counts = self
            .metadata
            .track_counts(&album.id)
            .await
            .map_err(|_| ImportError::TrackCounts)?;
        let needs_check = !u32::try_from(tracks.len()).is_ok_and(|count| counts.contains(&count));
        let mut tagged = Vec::with_capacity(tracks.len());
        for (file, _) in &tracks {
            let tags = self
                .tags
                .tags(&file.path)
                .await
                .map_err(|error| ImportError::Tags(library_message(error)))?;
            tagged.push((*file, tags));
        }
        let named = tracks
            .iter()
            .zip(track_stems(&tagged))
            .map(|((file, ext), stem)| (*file, stem, *ext));
        let cover = cover_art(&files).map(|(file, ext)| (file, "cover".to_owned(), ext));
        for (file, stem, ext) in named.chain(cover) {
            let destination = LibraryPath::album_file(artist, album, &stem, ext);
            self.library
                .copy(&file.path, &destination)
                .await
                .map_err(|error| ImportError::Copy(library_message(error)))?;
        }
        Ok(needs_check)
    }
}

/// Search for Artists, subscribe to them and list their Albums.
#[derive(Debug)]
pub struct Artists<M, S> {
    metadata: M,
    store: S,
}

impl<M: MusicMetadata, S: ArtistStore> Artists<M, S> {
    #[must_use]
    pub fn new(metadata: M, store: S) -> Self {
        Self { metadata, store }
    }

    /// Searches the source for Artists matching the trimmed query.
    ///
    /// # Errors
    /// `EmptyQuery` for a blank query, before the source is asked, or a metadata error.
    pub async fn search(&self, query: &str) -> Result<Vec<ArtistSummary>, Error> {
        let query = query.trim();
        if query.is_empty() {
            return Err(Error::EmptyQuery);
        }
        self.metadata.search_artists(query).await
    }

    /// Subscribes to an Artist and their Albums, each Wanted until it is in the Library. Returns
    /// the id the Artist is stored under, the source's current one, and whether it is new.
    ///
    /// # Errors
    /// `UnknownArtist`, or a metadata or store error; nothing is stored on error.
    pub async fn subscribe(&self, id: &MusicBrainzId) -> Result<(MusicBrainzId, bool), Error> {
        let artist = self
            .metadata
            .artist(id)
            .await?
            .ok_or(Error::UnknownArtist)?;
        let created = self.store.insert_artist(&artist).await?;
        Ok((artist.summary.id, created))
    }

    /// The subscribed Artists, ordered by name, then id.
    ///
    /// # Errors
    /// A store error.
    pub async fn list(&self) -> Result<Vec<ArtistSummary>, Error> {
        self.store.artists().await
    }

    /// A subscribed Artist's Albums, each with its state, by year with unknown years last,
    /// then title, then id.
    ///
    /// # Errors
    /// `UnknownArtist` if the Artist is not subscribed, or a store error.
    pub async fn albums(&self, id: &MusicBrainzId) -> Result<Vec<(Album, AlbumState)>, Error> {
        self.store.albums(id).await?.ok_or(Error::UnknownArtist)
    }

    /// Adds each subscribed Artist's new Albums, Wanted, and gives the stored ones the source's
    /// title and year. An Artist the source fails on or no longer has is skipped.
    ///
    /// # Errors
    /// A store error at once, else the first metadata error after every Artist was tried.
    pub async fn refresh(&self) -> Result<(), Error> {
        let mut failure = None;
        for stored in self.store.artists().await? {
            match self.metadata.artist(&stored.id).await {
                Ok(Some(artist)) => {
                    self.store.cover_albums(&stored.id, &artist.albums).await?;
                }
                Ok(None) => {}
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::block_on;
    use crate::downloads::NoPause;
    use crate::fakes::{FakeAlbumStore, FakeClient, FakeIndexer, FakeLibrary, FakeTagReader, hash};
    use crate::imports::IMPORT_ERROR_MAX_CHARS;
    use crate::{AddError, AudioFormat, DownloadLink, DownloadedFile, Release, TrackTags};

    fn mbid(n: u32) -> MusicBrainzId {
        MusicBrainzId::parse(&format!("00000000-0000-4000-8000-{n:012}")).expect("id")
    }

    fn summary(n: u32, name: &str) -> ArtistSummary {
        ArtistSummary {
            id: mbid(n),
            name: name.to_owned(),
            kind: None,
            country: None,
            disambiguation: None,
        }
    }

    fn album(n: u32, title: &str, year: Option<u16>) -> Album {
        Album {
            id: mbid(n),
            title: title.to_owned(),
            year,
        }
    }

    fn artist(n: u32, name: &str, albums: Vec<Album>) -> Artist {
        Artist {
            summary: summary(n, name),
            albums,
        }
    }

    #[derive(Clone, Default)]
    struct FakeMusicMetadata {
        found: Vec<ArtistSummary>,
        artists: Vec<(MusicBrainzId, Artist)>,
        queries: Arc<Mutex<Vec<String>>>,
        fail: bool,
        failing: Vec<MusicBrainzId>,
        asked: Arc<Mutex<Vec<MusicBrainzId>>>,
        counted: Arc<Mutex<Vec<MusicBrainzId>>>,
        counts: Vec<(MusicBrainzId, Vec<u32>)>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl MusicMetadata for FakeMusicMetadata {
        async fn search_artists(&self, query: &str) -> Result<Vec<ArtistSummary>, Error> {
            self.queries.lock().expect("lock").push(query.to_owned());
            if self.fail {
                return Err(Error::Metadata);
            }
            Ok(self.found.clone())
        }
        async fn artist(&self, id: &MusicBrainzId) -> Result<Option<Artist>, Error> {
            self.asked.lock().expect("lock").push(id.clone());
            if self.fail || self.failing.contains(id) {
                return Err(Error::Metadata);
            }
            Ok(self
                .artists
                .iter()
                .find(|(asked, _)| asked == id)
                .map(|(_, artist)| artist.clone()))
        }
        async fn track_counts(&self, album: &MusicBrainzId) -> Result<Vec<u32>, Error> {
            self.counted.lock().expect("lock").push(album.clone());
            if self.fail || self.failing.contains(album) {
                return Err(Error::Metadata);
            }
            Ok(self
                .counts
                .iter()
                .find(|(asked, _)| asked == album)
                .map_or_else(Vec::new, |(_, totals)| totals.clone()))
        }
    }

    fn source(artists: Vec<Artist>) -> FakeMusicMetadata {
        FakeMusicMetadata {
            artists: artists
                .into_iter()
                .map(|artist| (artist.summary.id.clone(), artist))
                .collect(),
            ..FakeMusicMetadata::default()
        }
    }

    type StoredArtist = (ArtistSummary, Vec<MusicBrainzId>);

    #[derive(Clone, Default)]
    struct FakeArtistStore {
        artists: Arc<Mutex<Vec<StoredArtist>>>,
        albums: Arc<Mutex<Vec<(Album, AlbumState)>>>,
        fail_reads: bool,
        fail_writes: bool,
    }

    fn cover(
        stored: &mut Vec<(Album, AlbumState)>,
        covered: &mut Vec<MusicBrainzId>,
        albums: &[Album],
    ) {
        for album in albums {
            match stored.iter_mut().find(|(a, _)| a.id == album.id) {
                Some((a, _)) => {
                    a.title.clone_from(&album.title);
                    a.year = album.year;
                }
                None => stored.push((album.clone(), wanted())),
            }
            if !covered.contains(&album.id) {
                covered.push(album.id.clone());
            }
        }
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl ArtistStore for FakeArtistStore {
        async fn insert_artist(&self, artist: &Artist) -> Result<bool, Error> {
            if self.fail_writes {
                return Err(Error::Store);
            }
            let mut artists = self.artists.lock().expect("lock");
            if artists.iter().any(|(s, _)| s.id == artist.summary.id) {
                return Ok(false);
            }
            let mut covered = Vec::new();
            cover(
                &mut self.albums.lock().expect("lock"),
                &mut covered,
                &artist.albums,
            );
            artists.push((artist.summary.clone(), covered));
            Ok(true)
        }
        async fn cover_albums(&self, id: &MusicBrainzId, albums: &[Album]) -> Result<bool, Error> {
            if self.fail_writes {
                return Err(Error::Store);
            }
            let mut artists = self.artists.lock().expect("lock");
            let Some((_, covered)) = artists.iter_mut().find(|(s, _)| s.id == *id) else {
                return Ok(false);
            };
            cover(&mut self.albums.lock().expect("lock"), covered, albums);
            Ok(true)
        }
        async fn artists(&self) -> Result<Vec<ArtistSummary>, Error> {
            if self.fail_reads {
                return Err(Error::Store);
            }
            let mut found: Vec<_> = self
                .artists
                .lock()
                .expect("lock")
                .iter()
                .map(|(s, _)| s.clone())
                .collect();
            found.sort_by_key(|a| (a.name.clone(), a.id.as_str().to_owned()));
            Ok(found)
        }
        async fn albums(
            &self,
            id: &MusicBrainzId,
        ) -> Result<Option<Vec<(Album, AlbumState)>>, Error> {
            if self.fail_reads {
                return Err(Error::Store);
            }
            let artists = self.artists.lock().expect("lock");
            let Some((_, covered)) = artists.iter().find(|(s, _)| s.id == *id) else {
                return Ok(None);
            };
            let mut found: Vec<_> = self
                .albums
                .lock()
                .expect("lock")
                .iter()
                .filter(|(a, _)| covered.contains(&a.id))
                .cloned()
                .collect();
            found.sort_by_key(|(a, _)| {
                (
                    a.year.is_none(),
                    a.year,
                    a.title.clone(),
                    a.id.as_str().to_owned(),
                )
            });
            Ok(Some(found))
        }
    }

    type TestArtists = Artists<FakeMusicMetadata, FakeArtistStore>;

    fn artists_on(metadata: &FakeMusicMetadata, store: &FakeArtistStore) -> TestArtists {
        Artists::new(metadata.clone(), store.clone())
    }

    fn subscribed(artists: &[Artist]) -> FakeArtistStore {
        let store = FakeArtistStore::default();
        let metadata = source(artists.to_vec());
        for artist in artists {
            block_on(artists_on(&metadata, &store).subscribe(&artist.summary.id))
                .expect("subscribe");
        }
        store
    }

    fn put_in_library(store: &FakeArtistStore, n: u32) {
        let id = mbid(n);
        for (album, state) in store.albums.lock().expect("lock").iter_mut() {
            if album.id == id {
                *state = in_library();
            }
        }
    }

    fn wanted() -> AlbumState {
        AlbumState::Wanted { import_error: None }
    }

    fn in_library() -> AlbumState {
        AlbumState::InLibrary { needs_check: false }
    }

    #[test]
    fn search_sends_the_trimmed_query_and_returns_matches() {
        let metadata = FakeMusicMetadata {
            found: vec![summary(2, "Radiohead"), summary(1, "Radiohead")],
            ..FakeMusicMetadata::default()
        };
        let artists = artists_on(&metadata, &FakeArtistStore::default());
        let found = block_on(artists.search("  radiohead \n")).expect("search");
        assert_eq!(found, metadata.found);
        assert_eq!(*metadata.queries.lock().expect("lock"), ["radiohead"]);
    }

    #[test]
    fn blank_search_is_refused_without_asking_the_source() {
        let metadata = FakeMusicMetadata::default();
        let artists = artists_on(&metadata, &FakeArtistStore::default());
        for query in ["", " \t\n "] {
            assert!(matches!(
                block_on(artists.search(query)),
                Err(Error::EmptyQuery)
            ));
        }
        assert!(metadata.queries.lock().expect("lock").is_empty());
    }

    #[test]
    fn search_failure_reaches_the_caller() {
        let metadata = FakeMusicMetadata {
            fail: true,
            ..FakeMusicMetadata::default()
        };
        let artists = artists_on(&metadata, &FakeArtistStore::default());
        assert!(matches!(
            block_on(artists.search("radiohead")),
            Err(Error::Metadata)
        ));
    }

    fn radiohead(albums: Vec<Album>) -> Artist {
        artist(1, "Radiohead", albums)
    }

    #[test]
    fn subscribing_stores_the_artist_with_their_albums_wanted_until_in_the_library() {
        let metadata = source(vec![
            radiohead(vec![
                album(11, "Kid A", Some(2000)),
                album(12, "Amnesiac", None),
                album(10, "OK Computer", Some(1997)),
            ]),
            artist(2, "Muse", vec![album(20, "Showbiz", Some(1999))]),
        ]);
        let store = FakeArtistStore::default();
        let artists = artists_on(&metadata, &store);
        assert_eq!(
            block_on(artists.subscribe(&mbid(1))).expect("subscribe"),
            (mbid(1), true)
        );
        assert_eq!(
            block_on(artists.list()).expect("list"),
            [summary(1, "Radiohead")]
        );
        put_in_library(&store, 11);
        assert_eq!(
            block_on(artists.albums(&mbid(1))).expect("albums"),
            [
                (album(10, "OK Computer", Some(1997)), wanted()),
                (album(11, "Kid A", Some(2000)), in_library()),
                (album(12, "Amnesiac", None), wanted()),
            ]
        );
    }

    #[test]
    fn subscribing_again_keeps_one_subscription() {
        let metadata = source(vec![radiohead(Vec::new())]);
        let artists = artists_on(&metadata, &FakeArtistStore::default());
        assert_eq!(
            block_on(artists.subscribe(&mbid(1))).expect("first"),
            (mbid(1), true)
        );
        assert_eq!(
            block_on(artists.subscribe(&mbid(1))).expect("second"),
            (mbid(1), false)
        );
        assert_eq!(
            block_on(artists.list()).expect("list"),
            [summary(1, "Radiohead")]
        );
    }

    #[test]
    fn subscribing_to_a_merged_artist_stores_it_under_its_current_id() {
        let merged = artist(5, "Radiohead", vec![album(10, "OK Computer", Some(1997))]);
        let metadata = FakeMusicMetadata {
            artists: vec![(mbid(1), merged.clone()), (mbid(5), merged)],
            ..FakeMusicMetadata::default()
        };
        let artists = artists_on(&metadata, &FakeArtistStore::default());
        assert_eq!(
            block_on(artists.subscribe(&mbid(1))).expect("subscribe"),
            (mbid(5), true)
        );
        assert_eq!(
            block_on(artists.list()).expect("list"),
            [summary(5, "Radiohead")]
        );
        assert!(matches!(
            block_on(artists.albums(&mbid(1))),
            Err(Error::UnknownArtist)
        ));
        assert_eq!(
            block_on(artists.subscribe(&mbid(5))).expect("again"),
            (mbid(5), false)
        );
        assert_eq!(block_on(artists.list()).expect("list").len(), 1);
    }

    #[test]
    fn subscribe_failures_reach_the_caller() {
        let known = source(vec![radiohead(Vec::new())]);
        let store = FakeArtistStore::default();
        let failing_source = FakeMusicMetadata {
            fail: true,
            ..known.clone()
        };
        assert!(matches!(
            block_on(artists_on(&failing_source, &store).subscribe(&mbid(1))),
            Err(Error::Metadata)
        ));
        assert!(store.artists.lock().expect("lock").is_empty());

        let failing_store = FakeArtistStore {
            fail_writes: true,
            ..FakeArtistStore::default()
        };
        assert!(matches!(
            block_on(artists_on(&known, &failing_store).subscribe(&mbid(1))),
            Err(Error::Store)
        ));
    }

    #[test]
    fn an_unknown_artist_cannot_be_subscribed_or_listed() {
        let metadata = source(vec![artist(
            2,
            "Muse",
            vec![album(20, "Showbiz", Some(1999))],
        )]);
        let artists = artists_on(&metadata, &FakeArtistStore::default());
        assert!(matches!(
            block_on(artists.subscribe(&mbid(1))),
            Err(Error::UnknownArtist)
        ));
        block_on(artists.subscribe(&mbid(2))).expect("subscribe");
        assert_eq!(
            block_on(artists.list()).expect("list"),
            [summary(2, "Muse")]
        );
        assert!(matches!(
            block_on(artists.albums(&mbid(1))),
            Err(Error::UnknownArtist)
        ));
        assert_eq!(
            block_on(artists.albums(&mbid(2))).expect("albums"),
            [(album(20, "Showbiz", Some(1999)), wanted())]
        );
    }

    #[test]
    fn store_read_failures_reach_the_caller() {
        let store = FakeArtistStore {
            fail_reads: true,
            ..FakeArtistStore::default()
        };
        let artists = artists_on(&FakeMusicMetadata::default(), &store);
        assert!(matches!(block_on(artists.list()), Err(Error::Store)));
        assert!(matches!(
            block_on(artists.albums(&mbid(1))),
            Err(Error::Store)
        ));
    }

    fn stored_albums(store: &FakeArtistStore, n: u32) -> Vec<(MusicBrainzId, bool)> {
        let artists = artists_on(&FakeMusicMetadata::default(), store);
        block_on(artists.albums(&mbid(n)))
            .expect("albums")
            .into_iter()
            .map(|(album, state)| (album.id, matches!(state, AlbumState::InLibrary { .. })))
            .collect()
    }

    #[test]
    fn refresh_adds_new_albums_as_wanted_and_keeps_the_stored_ones() {
        let muse = artist(2, "Muse", vec![album(20, "Showbiz", Some(1999))]);
        let store = subscribed(&[
            radiohead(vec![
                album(10, "OK Computer", Some(1997)),
                album(11, "Kid A", Some(2000)),
            ]),
            muse.clone(),
        ]);
        put_in_library(&store, 11);
        let metadata = source(vec![
            radiohead(vec![
                album(11, "Kid A", Some(2000)),
                album(13, "In Rainbows", Some(2007)),
                album(10, "OK Computer OKNOTOK", Some(2017)),
            ]),
            muse,
        ]);
        let artists = artists_on(&metadata, &store);
        block_on(artists.refresh()).expect("refresh");
        assert_eq!(
            block_on(artists.albums(&mbid(1))).expect("albums"),
            [
                (album(11, "Kid A", Some(2000)), in_library()),
                (album(13, "In Rainbows", Some(2007)), wanted()),
                (album(10, "OK Computer OKNOTOK", Some(2017)), wanted()),
            ]
        );
        assert_eq!(stored_albums(&store, 2), [(mbid(20), false)]);
    }

    #[test]
    fn an_artist_the_source_fails_on_is_skipped_and_the_others_still_refreshed() {
        let aphex = artist(1, "Aphex Twin", vec![album(10, "Syro", Some(2014))]);
        let store = subscribed(&[
            aphex,
            artist(2, "Muse", vec![album(20, "Showbiz", Some(1999))]),
        ]);
        let metadata = FakeMusicMetadata {
            failing: vec![mbid(1)],
            ..source(vec![
                artist(
                    1,
                    "Aphex Twin",
                    vec![
                        album(10, "Syro", Some(2014)),
                        album(11, "Selected Ambient Works", Some(1992)),
                    ],
                ),
                artist(
                    2,
                    "Muse",
                    vec![
                        album(20, "Showbiz", Some(1999)),
                        album(21, "Origin", Some(2001)),
                    ],
                ),
            ])
        };
        assert!(matches!(
            block_on(artists_on(&metadata, &store).refresh()),
            Err(Error::Metadata)
        ));
        assert_eq!(
            stored_albums(&store, 2),
            [(mbid(20), false), (mbid(21), false)]
        );
        assert_eq!(stored_albums(&store, 1), [(mbid(10), false)]);
        assert_eq!(*metadata.asked.lock().expect("lock"), [mbid(1), mbid(2)]);
    }

    #[test]
    fn an_artist_the_source_no_longer_has_is_skipped_and_a_merged_one_kept_under_its_stored_id() {
        let store = subscribed(&[
            artist(1, "Aphex Twin", vec![album(10, "Syro", Some(2014))]),
            artist(2, "Muse", vec![album(20, "Showbiz", Some(1999))]),
        ]);
        let merged = artist(
            7,
            "Muse",
            vec![
                album(20, "Showbiz", Some(1999)),
                album(21, "Origin", Some(2001)),
            ],
        );
        let metadata = FakeMusicMetadata {
            artists: vec![(mbid(2), merged)],
            ..FakeMusicMetadata::default()
        };
        block_on(artists_on(&metadata, &store).refresh()).expect("refresh");
        assert_eq!(stored_albums(&store, 1), [(mbid(10), false)]);
        assert_eq!(
            stored_albums(&store, 2),
            [(mbid(20), false), (mbid(21), false)]
        );
        assert_eq!(
            block_on(artists_on(&metadata, &store).list()).expect("list"),
            [summary(1, "Aphex Twin"), summary(2, "Muse")]
        );
    }

    #[test]
    fn a_store_failure_stops_the_artist_refresh() {
        let metadata = FakeMusicMetadata::default();
        let unreadable = FakeArtistStore {
            fail_reads: true,
            ..FakeArtistStore::default()
        };
        assert!(matches!(
            block_on(artists_on(&metadata, &unreadable).refresh()),
            Err(Error::Store)
        ));
        assert!(metadata.asked.lock().expect("lock").is_empty());

        let both = [
            artist(1, "Aphex Twin", vec![album(10, "Syro", Some(2014))]),
            artist(2, "Muse", vec![album(20, "Showbiz", Some(1999))]),
        ];
        let known = source(both.to_vec());
        let store = subscribed(&both);
        let unwritable = FakeArtistStore {
            fail_writes: true,
            ..store.clone()
        };
        assert!(matches!(
            block_on(artists_on(&known, &unwritable).refresh()),
            Err(Error::Store)
        ));
        assert_eq!(*known.asked.lock().expect("lock"), [mbid(1)]);
    }

    #[test]
    fn musicbrainz_id_is_a_uuid_kept_lowercase() {
        let upper = MusicBrainzId::parse("A74B1B7F-71A5-4011-9441-D0B5E4122711").expect("id");
        assert_eq!(upper.as_str(), "a74b1b7f-71a5-4011-9441-d0b5e4122711");
        let lower = MusicBrainzId::parse("a74b1b7f-71a5-4011-9441-d0b5e4122711").expect("id");
        assert_eq!(lower.as_str(), "a74b1b7f-71a5-4011-9441-d0b5e4122711");
    }

    #[test]
    fn musicbrainz_id_rejects_what_is_not_a_uuid() {
        for (case, input) in [
            ("empty", ""),
            ("no hyphens", "a74b1b7f71a540119441d0b5e4122711"),
            ("35 chars", "a74b1b7f-71a5-4011-9441-d0b5e412271"),
            ("37 chars", "a74b1b7f-71a5-4011-9441-d0b5e41227111"),
            ("hyphen moved", "a74b1b7-f71a5-4011-9441-d0b5e4122711"),
            (
                "hex digit for a hyphen",
                "a74b1b7fa71a5-4011-9441-d0b5e4122711",
            ),
            ("not hex", "g74b1b7f-71a5-4011-9441-d0b5e4122711"),
            ("braces", "{74b1b7f-71a5-4011-9441-d0b5e412271}"),
            ("leading space", " a74b1b7f-71a5-4011-9441-d0b5e412271"),
        ] {
            assert_eq!(MusicBrainzId::parse(input), None, "{case}");
        }
    }

    const NOW: i64 = 1_717_200_000;

    fn june_2024() -> i64 {
        NOW
    }

    fn broken_clock() -> i64 {
        i64::MAX
    }

    struct AlbumRig {
        store: FakeAlbumStore,
        indexer: FakeIndexer,
        client: FakeClient,
        downloads: AlbumDownloads<FakeAlbumStore, FakeIndexer, FakeClient>,
    }

    fn album_rig(
        albums: Vec<(Album, &str)>,
        store: FakeAlbumStore,
        indexer: FakeIndexer,
        rules: AlbumRules,
        now: fn() -> i64,
    ) -> AlbumRig {
        *store.albums.lock().expect("lock") = albums
            .into_iter()
            .map(|(album, artist)| (album, artist.to_owned()))
            .collect();
        let client = FakeClient::default();
        let downloads =
            AlbumDownloads::new(store.clone(), indexer.clone(), client.clone(), rules, now);
        AlbumRig {
            store,
            indexer,
            client,
            downloads,
        }
    }

    fn rig(albums: Vec<(Album, &str)>) -> AlbumRig {
        let store = FakeAlbumStore::default();
        let rules = AlbumRules::default();
        album_rig(albums, store, FakeIndexer::default(), rules, june_2024)
    }

    fn pass(rig: &AlbumRig) -> Result<(), Error> {
        block_on(rig.downloads.search_wanted(&NoPause))
    }

    fn offer(title: &str, link: u32, seeders: u32) -> Release {
        Release {
            title: title.to_owned(),
            size: 1_000_000,
            seeders,
            link: DownloadLink::new(link.to_string()),
        }
    }

    fn offers(rig: &AlbumRig, releases: Vec<Release>) {
        *rig.indexer.album_results.lock().expect("lock") = releases;
    }

    fn at_now(outcome: SearchOutcome) -> LastSearch {
        LastSearch {
            at: NOW,
            outcome,
            import_error: None,
        }
    }

    fn last(rig: &AlbumRig, n: u32) -> Option<LastSearch> {
        let searches = rig.store.searches.lock().expect("lock");
        let id = mbid(n);
        searches
            .iter()
            .find(|(s, _)| *s == id)
            .map(|(_, last)| last.clone())
    }

    fn added(rig: &AlbumRig) -> Vec<InfoHash> {
        let adds = rig.client.adds.lock().expect("lock");
        adds.iter().map(|t| t.hash.clone()).collect()
    }

    fn queried(rig: &AlbumRig) -> Vec<MusicBrainzId> {
        let queries = rig.indexer.album_queries.lock().expect("lock");
        queries.iter().map(|q| q.0.clone()).collect()
    }

    struct CountingPause {
        indexer: FakeIndexer,
        seen: Arc<Mutex<Vec<usize>>>,
    }

    impl Pause for CountingPause {
        fn pause(&self) -> impl Future<Output = ()> + Send {
            let count = self.indexer.album_queries.lock().expect("lock").len();
            self.seen.lock().expect("lock").push(count);
            std::future::ready(())
        }
    }

    #[test]
    fn wanted_album_pass_sends_the_best_release() {
        let mp3_first = AlbumRules {
            preferred: AudioFormat::Mp3At320,
            fallback: AudioFormat::Flac,
        };
        for (rules, expected) in [(AlbumRules::default(), hash(3)), (mp3_first, hash(1))] {
            let albums = vec![(album(10, "OK Computer", Some(1997)), "Radiohead")];
            let store = FakeAlbumStore::default();
            let rig = album_rig(albums, store, FakeIndexer::default(), rules, june_2024);
            offers(
                &rig,
                vec![
                    offer("Radiohead - OK Computer [MP3 320]", 1, 99),
                    offer("Radiohead - OK Computer (FLAC)", 2, 5),
                    offer("Radiohead - OK Computer FLAC", 3, 9),
                    offer("Other - OK Computer FLAC", 4, 500),
                ],
            );
            pass(&rig).expect("pass");
            assert_eq!(
                *rig.indexer.album_queries.lock().expect("lock"),
                [(mbid(10), "Radiohead".to_owned(), "OK Computer".to_owned())]
            );
            assert_eq!(added(&rig), std::slice::from_ref(&expected), "{rules:?}");
            assert_eq!(
                last(&rig, 10),
                Some(at_now(SearchOutcome::Sent(expected))),
                "{rules:?}"
            );
        }
    }

    #[test]
    fn album_without_a_release_records_not_found() {
        let cases = [
            (
                "matchable",
                "Kid A",
                vec![
                    offer("Radiohead - Kid A MP3 V0", 1, 9),
                    offer("Other - Kid A FLAC", 2, 9),
                ],
                1,
            ),
            (
                "unmatchable",
                "???",
                vec![offer("Radiohead - ??? FLAC", 1, 9)],
                0,
            ),
        ];
        for (case, title, releases, queries) in cases {
            let rig = rig(vec![(album(10, title, Some(2000)), "Radiohead")]);
            offers(&rig, releases);
            pass(&rig).expect("pass");
            assert_eq!(
                last(&rig, 10),
                Some(at_now(SearchOutcome::NotFound)),
                "{case}"
            );
            assert_eq!(added(&rig), Vec::new(), "{case}");
            assert_eq!(queried(&rig).len(), queries, "{case}");
        }
    }

    #[test]
    fn indexer_failure_records_failed_and_the_pass_goes_on() {
        let albums = vec![
            (album(10, "OK Computer", Some(1997)), "Radiohead"),
            (album(11, "Kid A", Some(2000)), "Radiohead"),
        ];
        let indexer = FakeIndexer {
            fail_search: true,
            ..FakeIndexer::default()
        };
        let store = FakeAlbumStore::default();
        let rig = album_rig(albums, store, indexer, AlbumRules::default(), june_2024);
        pass(&rig).expect("pass");
        assert_eq!(queried(&rig), [mbid(10), mbid(11)]);
        assert_eq!(last(&rig, 10), Some(at_now(SearchOutcome::Failed)));
        assert_eq!(last(&rig, 11), Some(at_now(SearchOutcome::Failed)));
        assert_eq!(added(&rig), Vec::new());
    }

    #[test]
    fn rejected_album_add_releases_the_claim() {
        let rig = rig(vec![(album(10, "OK Computer", Some(1997)), "Radiohead")]);
        offers(&rig, vec![offer("Radiohead - OK Computer FLAC", 1, 9)]);
        *rig.client.result.lock().expect("lock") = Some(AddError::Rejected);
        pass(&rig).expect("pass");
        assert_eq!(added(&rig), [hash(1)]);
        assert_eq!(last(&rig, 10), Some(at_now(SearchOutcome::Failed)));
    }

    #[test]
    fn pass_searches_only_wanted_unsent_albums_of_a_known_past_year() {
        let albums = vec![
            (album(10, "Album 10", Some(2024)), "Radiohead"),
            (album(11, "Album 11", Some(1997)), "Radiohead"),
            (album(12, "Album 12", None), "Radiohead"),
            (album(13, "Album 13", Some(2025)), "Radiohead"),
            (album(14, "Album 14", Some(1997)), "Radiohead"),
            (album(15, "Album 15", Some(1997)), "Radiohead"),
            (album(16, "Album 16", Some(1997)), "Radiohead"),
            (album(17, "Album 17", Some(1997)), "Radiohead"),
        ];
        let rig = rig(albums);
        rig.store.library.lock().expect("lock").push(mbid(14));
        let sent = LastSearch {
            at: 5,
            outcome: SearchOutcome::Sent(hash(9)),
            import_error: None,
        };
        let retried = |outcome| LastSearch {
            at: 1,
            outcome,
            import_error: None,
        };
        *rig.store.searches.lock().expect("lock") = vec![
            (mbid(16), retried(SearchOutcome::NotFound)),
            (mbid(11), sent.clone()),
            (mbid(17), retried(SearchOutcome::Failed)),
        ];
        let pause = CountingPause {
            indexer: rig.indexer.clone(),
            seen: Arc::default(),
        };
        block_on(rig.downloads.search_wanted(&pause)).expect("pass");
        assert_eq!(queried(&rig), [mbid(10), mbid(15), mbid(16), mbid(17)]);
        assert_eq!(*pause.seen.lock().expect("lock"), [1, 2, 3, 4]);
        assert_eq!(last(&rig, 11), Some(sent));
    }

    #[test]
    fn album_pass_stops_at_a_store_or_clock_failure() {
        let broken = |store| (store, june_2024 as fn() -> i64);
        let cases = [
            (
                "wanted",
                broken(FakeAlbumStore {
                    fail_wanted: true,
                    ..FakeAlbumStore::default()
                }),
                (|e| matches!(e, Error::Store)) as fn(&Error) -> bool,
                vec![],
            ),
            (
                "searches",
                broken(FakeAlbumStore {
                    fail_searches: true,
                    ..FakeAlbumStore::default()
                }),
                |e| matches!(e, Error::Store),
                vec![],
            ),
            (
                "writes",
                broken(FakeAlbumStore {
                    fail_writes: true,
                    ..FakeAlbumStore::default()
                }),
                |e| matches!(e, Error::Store),
                vec![mbid(10)],
            ),
            (
                "clock",
                (FakeAlbumStore::default(), broken_clock as fn() -> i64),
                |e| matches!(e, Error::Clock),
                vec![],
            ),
        ];
        for (case, (store, now), is_expected, queries) in cases {
            let albums = vec![
                (album(10, "OK Computer", Some(1997)), "Radiohead"),
                (album(11, "Kid A", Some(2000)), "Radiohead"),
            ];
            let rules = AlbumRules::default();
            let rig = album_rig(albums, store, FakeIndexer::default(), rules, now);
            let failure = pass(&rig).expect_err(case);
            assert!(is_expected(&failure), "{case}: {failure:?}");
            assert_eq!(queried(&rig), queries, "{case}");
        }
    }

    struct ImportRig {
        store: FakeAlbumStore,
        client: FakeClient,
        library: FakeLibrary,
        tags: FakeTagReader,
        metadata: FakeMusicMetadata,
    }

    fn import_rig(albums: Vec<(Album, &str)>) -> ImportRig {
        let store = FakeAlbumStore::default();
        *store.albums.lock().expect("lock") = albums
            .into_iter()
            .map(|(album, artist)| (album, artist.to_owned()))
            .collect();
        ImportRig {
            store,
            client: FakeClient::default(),
            library: FakeLibrary::default(),
            tags: FakeTagReader::default(),
            metadata: FakeMusicMetadata::default(),
        }
    }

    fn sent(rig: &ImportRig, album: u32, h: u32) {
        let (id, hash) = (mbid(album), hash(h));
        assert!(block_on(rig.store.claim_album_download(&id, &hash, NOW)).expect("claim"));
    }

    fn downloaded(rig: &ImportRig, h: u32, percent: u8, names: &[&str]) {
        let files: Vec<_> = names
            .iter()
            .map(|name| DownloadedFile {
                name: PathBuf::from(name),
                path: Path::new("/downloads").join(name),
                size: 1,
            })
            .collect();
        let mut tags = rig.tags.tags.lock().expect("lock");
        for file in &files {
            tags.insert(file.path.clone(), TrackTags::default());
        }
        rig.client
            .listed
            .lock()
            .expect("lock")
            .push((hash(h), percent));
        rig.client
            .files
            .lock()
            .expect("lock")
            .push((hash(h), files));
    }

    fn tag(rig: &ImportRig, name: &str, title: &str, track: u32) {
        let tags = TrackTags {
            title: Some(title.to_owned()),
            track: Some(track),
            disc: None,
        };
        let path = Path::new("/downloads").join(name);
        rig.tags.tags.lock().expect("lock").insert(path, tags);
    }

    fn import_pass(rig: &ImportRig) -> Result<(), Error> {
        let imports = AlbumImports::new(
            rig.store.clone(),
            rig.client.clone(),
            rig.library.clone(),
            rig.tags.clone(),
            rig.metadata.clone(),
        );
        block_on(imports.run())
    }

    fn album_copies(rig: &ImportRig) -> Vec<String> {
        let copies = rig.library.copies.lock().expect("lock");
        copies
            .iter()
            .map(|(to, from)| format!("{} <- {}", to.join("/"), from.display()))
            .collect()
    }

    fn import_error(rig: &ImportRig, album: u32) -> Option<String> {
        let searches = rig.store.searches.lock().expect("lock");
        let id = mbid(album);
        let (_, last) = searches.iter().find(|(s, _)| *s == id)?;
        last.import_error.clone()
    }

    fn imported(rig: &ImportRig) -> Vec<MusicBrainzId> {
        rig.store.library.lock().expect("lock").clone()
    }

    fn counts(rig: &mut ImportRig, album: u32, totals: &[u32]) {
        rig.metadata.counts.push((mbid(album), totals.to_vec()));
    }

    fn needing_check(rig: &ImportRig) -> Vec<MusicBrainzId> {
        rig.store.needs_check.lock().expect("lock").clone()
    }

    fn lookups(rig: &ImportRig) -> Vec<MusicBrainzId> {
        rig.metadata.counted.lock().expect("lock").clone()
    }

    fn client_calls(rig: &ImportRig) -> Vec<&'static str> {
        rig.client.calls.lock().expect("lock").clone()
    }

    type Prepare = fn(&ImportRig);
    type Fail = fn(&mut ImportRig);

    fn two_albums() -> ImportRig {
        import_rig(vec![
            (album(1, "OK Computer", Some(1997)), "Radiohead"),
            (album(2, "Dummy", Some(1994)), "Portishead"),
        ])
    }

    #[test]
    fn completed_albums_are_copied_under_their_tag_names_and_marked() {
        let mut rig = two_albums();
        counts(&mut rig, 1, &[3, 2]);
        counts(&mut rig, 2, &[1]);
        sent(&rig, 1, 1);
        sent(&rig, 2, 2);
        let names = [
            "OKC/a.flac",
            "OKC/b.flac",
            "OKC/c.mp3",
            "OKC/Cover.JPG",
            "OKC/back.jpg",
        ];
        downloaded(&rig, 1, 100, &names);
        downloaded(&rig, 2, 100, &["D/x.flac"]);
        tag(&rig, "OKC/a.flac", "Paranoid Android", 2);
        tag(&rig, "OKC/b.flac", "Airbag", 1);
        tag(&rig, "D/x.flac", "Wandering Star", 2);
        import_pass(&rig).expect("pass");
        assert_eq!(
            album_copies(&rig),
            [
                "Portishead/Dummy (1994)/02 - Wandering Star.flac <- /downloads/D/x.flac",
                "Radiohead/OK Computer (1997)/01 - Airbag.flac <- /downloads/OKC/b.flac",
                "Radiohead/OK Computer (1997)/02 - Paranoid Android.flac <- /downloads/OKC/a.flac",
                "Radiohead/OK Computer (1997)/cover.jpg <- /downloads/OKC/Cover.JPG",
            ]
        );
        assert_eq!(imported(&rig), [mbid(1), mbid(2)]);
        assert_eq!(needing_check(&rig), []);
        assert_eq!(lookups(&rig), [mbid(1), mbid(2)]);
        assert_eq!((import_error(&rig, 1), import_error(&rig, 2)), (None, None));
        assert_eq!(client_calls(&rig), ["progress", "files", "files"]);
    }

    #[test]
    fn album_whose_track_count_matches_no_release_is_imported_as_needs_check() {
        let rows: [(&str, &[u32]); 2] = [("other totals", &[3, 1]), ("no release", &[])];
        for (row, totals) in rows {
            let mut rig = two_albums();
            sent(&rig, 1, 1);
            sent(&rig, 2, 2);
            downloaded(&rig, 1, 100, &["a.flac", "b.flac"]);
            downloaded(&rig, 2, 100, &["x.flac"]);
            counts(&mut rig, 1, totals);
            counts(&mut rig, 2, &[1]);
            import_pass(&rig).expect("pass");
            assert_eq!(imported(&rig), [mbid(1), mbid(2)], "{row}");
            assert_eq!(needing_check(&rig), [mbid(1)], "{row}");
            assert_eq!(import_error(&rig, 1), None, "{row}");
            assert_eq!(album_copies(&rig).len(), 3, "{row}");
        }
    }

    #[test]
    fn failed_album_import_stores_its_error_and_copies_nothing() {
        let rows: [(&[&str], &str); 4] = [
            (
                &["x/cover.jpg", "x/notes.txt"],
                "the download has no audio file",
            ),
            (
                &["x/1.flac"],
                "the torrent client did not list the download's files",
            ),
            (
                &["x/1.flac", "x/2.flac"],
                "could not read the track tags: cannot open the file",
            ),
            (
                &["x/1.flac", "x/2.flac"],
                "MusicBrainz did not list the Album's track counts",
            ),
        ];
        for (names, error) in rows {
            let mut rig = import_rig(vec![(album(1, "OK Computer", None), "Radiohead")]);
            sent(&rig, 1, 1);
            downloaded(&rig, 1, 100, names);
            *rig.client.files_down.lock().expect("lock") = error.contains("torrent client");
            if error.contains("MusicBrainz") {
                rig.metadata.failing = vec![mbid(1)];
            }
            if error.contains("track tags") || error.contains("MusicBrainz") {
                let unreadable = Path::new("/downloads/x/2.flac");
                rig.tags.tags.lock().expect("lock").remove(unreadable);
            }
            import_pass(&rig).expect("pass");
            assert_eq!(import_error(&rig, 1).as_deref(), Some(error), "{error}");
            assert!(album_copies(&rig).is_empty(), "{error}");
            assert_eq!(imported(&rig), [], "{error}");
            let reached = error.contains("track tags") || error.contains("MusicBrainz");
            let expected = if reached { vec![mbid(1)] } else { vec![] };
            assert_eq!(lookups(&rig), expected, "{error}");
        }
    }

    #[test]
    fn failed_album_copy_is_capped_stored_and_retried() {
        let mut rig = import_rig(vec![(album(1, "OK Computer", None), "Radiohead")]);
        sent(&rig, 1, 1);
        downloaded(&rig, 1, 100, &["a.flac"]);
        rig.library.fail = Some("é".repeat(300));
        import_pass(&rig).expect("first pass");
        let error = import_error(&rig, 1).expect("an error");
        assert_eq!(error.chars().count(), IMPORT_ERROR_MAX_CHARS);
        assert!(error.starts_with("could not copy into the Library: é"));
        assert_eq!(imported(&rig), []);
        rig.library.fail = None;
        import_pass(&rig).expect("second pass");
        assert_eq!(imported(&rig), [mbid(1)]);
        assert_eq!(import_error(&rig, 1), None);
        let copied = "Radiohead/OK Computer/01 - a.flac <- /downloads/a.flac";
        assert_eq!(album_copies(&rig), [copied]);
    }

    #[test]
    fn album_without_a_finished_sent_download_is_not_imported() {
        let rows: [(&str, Prepare); 4] = [
            ("unfinished", |rig| sent(rig, 1, 1)),
            ("not found", |rig| {
                let search = at_now(SearchOutcome::NotFound);
                block_on(rig.store.record_album_search(&mbid(1), &search)).expect("record");
            }),
            ("never searched", |_| {}),
            ("in the library", |rig| {
                sent(rig, 1, 1);
                rig.store.library.lock().expect("lock").push(mbid(1));
            }),
        ];
        for (row, prepare) in rows {
            let rig = import_rig(vec![(album(1, "OK Computer", None), "Radiohead")]);
            prepare(&rig);
            let before = imported(&rig);
            let unfinished = row == "unfinished";
            downloaded(&rig, 1, if unfinished { 99 } else { 100 }, &["a.flac"]);
            import_pass(&rig).expect("pass");
            let calls: &[&str] = if unfinished { &["progress"] } else { &[] };
            assert_eq!(client_calls(&rig), calls, "{row}");
            assert!(album_copies(&rig).is_empty(), "{row}");
            assert_eq!(imported(&rig), before, "{row}");
        }
    }

    #[test]
    fn album_import_failures_end_the_pass() {
        let rows: [(&str, Fail); 5] = [
            ("progress", |rig| {
                *rig.client.progress_down.lock().expect("lock") = true;
            }),
            ("wanted_albums", |rig| rig.store.fail_wanted = true),
            ("album_searches", |rig| rig.store.fail_searches = true),
            ("mark_album_imported", |rig| rig.store.fail_writes = true),
            ("record_album_import_failure", |rig| {
                rig.store.fail_writes = true;
            }),
        ];
        for (row, fail) in rows {
            let mut rig = two_albums();
            sent(&rig, 1, 1);
            sent(&rig, 2, 2);
            let first = if row == "record_album_import_failure" {
                "a.txt"
            } else {
                "a.flac"
            };
            downloaded(&rig, 1, 100, &[first]);
            downloaded(&rig, 2, 100, &["b.flac"]);
            fail(&mut rig);
            let failure = import_pass(&rig).expect_err(row);
            let kind = (row == "progress", &failure);
            let expected = matches!(kind, (true, Error::TorrentClient) | (false, Error::Store));
            assert!(expected, "{row}: {failure:?}");
            let calls = match row {
                "progress" => vec!["progress"],
                "wanted_albums" | "album_searches" => vec![],
                _ => vec!["progress", "files"],
            };
            assert_eq!(client_calls(&rig), calls, "{row}");
            assert!(
                album_copies(&rig)
                    .iter()
                    .all(|copy| !copy.starts_with("Portishead"))
            );
        }
    }

    struct RacingLibrary {
        inner: FakeLibrary,
        store: FakeAlbumStore,
        reclaim: bool,
    }

    impl Library for RacingLibrary {
        async fn copy(&self, source: &Path, destination: &LibraryPath) -> Result<(), Error> {
            if self.reclaim {
                let id = mbid(1);
                let (first, second) = (hash(1), hash(9));
                self.store.release_album_download(&id, &first, NOW).await?;
                self.store.claim_album_download(&id, &second, NOW).await?;
            } else {
                let mut library = self.store.library.lock().expect("lock");
                if !library.contains(&mbid(1)) {
                    library.push(mbid(1));
                }
            }
            self.inner.copy(source, destination).await
        }
    }

    #[test]
    fn album_claimed_again_or_imported_during_the_copy_is_left_alone() {
        for (reclaim, copy_fails) in [(true, false), (true, true), (false, false), (false, true)] {
            let rig = import_rig(vec![(album(1, "OK Computer", None), "Radiohead")]);
            sent(&rig, 1, 1);
            downloaded(&rig, 1, 100, &["a.flac"]);
            let inner = FakeLibrary {
                fail: copy_fails.then(|| "busy".to_owned()),
                ..FakeLibrary::default()
            };
            let library = RacingLibrary {
                inner,
                store: rig.store.clone(),
                reclaim,
            };
            let imports = AlbumImports::new(
                rig.store.clone(),
                rig.client.clone(),
                library,
                rig.tags.clone(),
                rig.metadata.clone(),
            );
            block_on(imports.run()).expect("pass");
            let row = format!("reclaim {reclaim}, copy fails {copy_fails}");
            if reclaim {
                assert_eq!(imported(&rig), [], "{row}");
                let searches = rig.store.searches.lock().expect("lock");
                let outcomes: Vec<_> = searches.iter().map(|(_, l)| l.outcome.clone()).collect();
                assert_eq!(outcomes, [SearchOutcome::Sent(hash(9))], "{row}");
            } else {
                assert_eq!(imported(&rig), [mbid(1)], "{row}");
            }
            assert_eq!(needing_check(&rig), [], "{row}");
            assert_eq!(import_error(&rig, 1), None, "{row}");
        }
    }
}
