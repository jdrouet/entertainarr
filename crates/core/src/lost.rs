//! The sent downloads of every kind of item, and how long each has been missing.

use crate::{Error, InfoHash};

/// Port to the sent downloads of every kind of item.
pub trait SentDownloadStore: Send + Sync + 'static {
    /// Hashes claimed by an item not in the Library, each once, in no set order.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be read.
    fn sent_downloads(&self) -> impl Future<Output = Result<Vec<InfoHash>, Error>> + Send;
    /// Atomic. Starts the missing period of each claim in `missing` at `at` unless it already
    /// runs, and forgets the period of every other claim. Then releases, as a failed add does,
    /// each claim not in the Library whose period started at `lost_before` or earlier.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be written; nothing changes then.
    fn record_missing(
        &self,
        missing: &[InfoHash],
        at: i64,
        lost_before: i64,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}
