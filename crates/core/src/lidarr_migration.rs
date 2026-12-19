//! The lidarr Migration: lidarr's Artists and the Album files it has on disk.

use crate::{Artist, Error, MusicBrainzId};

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
