//! The lidarr Migration: lidarr's Artists and the Album files it has on disk.

use crate::{Artist, Error, MusicBrainzId};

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
