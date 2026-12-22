//! Releases the claims whose download the torrent client no longer lists.

use crate::{Error, InfoHash, TorrentClient};

const LOST_AFTER_SECS: i64 = 60 * 60;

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

/// Finds the sent downloads that have been missing from the torrent client for an hour.
#[derive(Debug)]
pub struct LostDownloads<S, C> {
    store: S,
    client: C,
    now: fn() -> i64,
}

impl<S: SentDownloadStore, C: TorrentClient> LostDownloads<S, C> {
    /// Reads claims from `store` and compares them with what `client` lists.
    pub fn new(store: S, client: C, now: fn() -> i64) -> Self {
        Self { store, client, now }
    }

    /// One pass. An unanswered listing restarts every period.
    ///
    /// # Errors
    /// Returns an error if the client cannot be queried or the store fails.
    pub async fn run(&self) -> Result<(), Error> {
        let sent = self.store.sent_downloads().await?;
        let listing = self.client.progress(&sent).await;
        // Read after the answer: the listing is at least this old.
        let at = (self.now)();
        let missing: Vec<_> = match &listing {
            Ok(listed) => sent
                .into_iter()
                .filter(|hash| !listed.iter().any(|(found, _)| found == hash))
                .collect(),
            Err(_) => Vec::new(),
        };
        self.store
            .record_missing(&missing, at, at.saturating_sub(LOST_AFTER_SECS))
            .await?;
        listing.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_on;
    use crate::fakes::{FakeClient, FakeSentDownloads, clock, hash, set_clock};

    struct Rig {
        store: FakeSentDownloads,
        client: FakeClient,
    }

    impl Rig {
        fn claiming(hashes: &[u32]) -> Self {
            let store = FakeSentDownloads::default();
            let claims = hashes.iter().map(|&n| (hash(n), None));
            store.claims.lock().expect("lock").extend(claims);
            Self {
                store,
                client: FakeClient::default(),
            }
        }

        /// Runs one pass at `at` with the client listing `listed` at 0 %.
        fn pass(&self, at: i64, listed: &[u32]) -> Result<(), Error> {
            set_clock(at);
            *self.client.listed.lock().expect("lock") =
                listed.iter().map(|&n| (hash(n), 0)).collect();
            block_on(LostDownloads::new(self.store.clone(), self.client.clone(), clock).run())
        }

        fn sent(&self) -> Vec<InfoHash> {
            block_on(self.store.sent_downloads()).expect("sent")
        }
    }

    #[test]
    fn download_missing_from_every_listing_for_an_hour_is_released() {
        let rig = Rig::claiming(&[1, 2]);
        for at in [0, 1800, 3599] {
            rig.pass(at, &[2]).expect("pass");
            assert_eq!(rig.sent(), [hash(1), hash(2)], "at {at}");
        }
        rig.pass(3600, &[2]).expect("pass");
        assert_eq!(rig.sent(), [hash(2)]);
    }

    #[test]
    fn relisted_download_starts_its_hour_over() {
        let rig = Rig::claiming(&[1]);
        rig.pass(0, &[]).expect("pass");
        rig.pass(3000, &[1]).expect("pass");
        rig.pass(3300, &[]).expect("pass");
        rig.pass(6600, &[]).expect("pass");
        assert_eq!(rig.sent(), [hash(1)]);
        rig.pass(6900, &[]).expect("pass");
        assert_eq!(rig.sent(), []);
    }

    #[test]
    fn unanswered_listing_releases_nothing_and_starts_the_hour_over() {
        let rig = Rig::claiming(&[1]);
        rig.pass(0, &[]).expect("pass");
        *rig.client.progress_down.lock().expect("lock") = true;
        assert!(matches!(rig.pass(3600, &[]), Err(Error::TorrentClient)));
        assert_eq!(rig.sent(), [hash(1)]);
        *rig.client.progress_down.lock().expect("lock") = false;
        rig.pass(3700, &[]).expect("pass");
        assert_eq!(rig.sent(), [hash(1)]);
        rig.pass(7300, &[]).expect("pass");
        assert_eq!(rig.sent(), []);
    }
}
