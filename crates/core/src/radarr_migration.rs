//! The radarr Migration: radarr's Movies and the files it has on disk.

use crate::{Error, Movie, TmdbId};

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

#[cfg(test)]
mod tests {
    use crate::Error;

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
}
