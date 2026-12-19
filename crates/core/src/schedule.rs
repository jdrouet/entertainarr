//! Background job schedule: when a job last ran, and how long until it is due again.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::Error;

/// A background job with a persisted last run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Job {
    /// Refreshing subscribed Shows from the metadata source.
    Refresh,
    /// Refreshing subscribed Movies from the metadata source.
    MovieRefresh,
    /// Refreshing subscribed Artists from the metadata source.
    ArtistRefresh,
    /// Searching for missing Episodes, Movies and Albums.
    Search,
}

impl Job {
    /// The key the job is stored under.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Refresh => "refresh",
            Self::MovieRefresh => "movie_refresh",
            Self::ArtistRefresh => "artist_refresh",
            Self::Search => "search",
        }
    }
}

/// Persistence port for each job's last run, in Unix seconds.
pub trait ScheduleStore: Send + Sync + 'static {
    /// Returns `None` if the job has no schedule record.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be read.
    fn last_run(&self, job: Job) -> impl Future<Output = Result<Option<i64>, Error>> + Send;
    /// Records the job's last run, replacing the previous one.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be written.
    fn set_last_run(&self, job: Job, at: i64) -> impl Future<Output = Result<(), Error>> + Send;
}

/// Decides how long each job waits before its next pass, so a restart neither
/// reruns a job at once nor postpones an overdue one.
#[derive(Debug)]
pub struct Schedule<S> {
    store: S,
    now: fn() -> i64,
    // Last known run per job; keeps the cadence when the store fails.
    last: Mutex<BTreeMap<Job, i64>>,
}

impl<S: ScheduleStore> Schedule<S> {
    /// `now` supplies the Unix time in seconds.
    #[must_use]
    pub fn new(store: S, now: fn() -> i64) -> Self {
        Self {
            store,
            now,
            last: Mutex::default(),
        }
    }

    fn remembered(&self, job: Job) -> Option<i64> {
        let last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.get(&job).copied()
    }

    fn remember(&self, job: Job, at: i64) {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.insert(job, at);
    }

    /// How long to wait before the job's next pass, and a store error for the caller to log.
    /// A job that never ran waits a full `period` and starts its record now; an overdue one waits
    /// zero. The wait never exceeds `period`, even if the clock went backwards.
    pub async fn wait(&self, job: Job, period: Duration) -> (Duration, Option<Error>) {
        let now = (self.now)();
        let (stored, mut error) = match self.store.last_run(job).await {
            Ok(stored) => (stored, None),
            Err(e) => (None, Some(e)),
        };
        let max = i64::try_from(period.as_secs()).unwrap_or(i64::MAX);
        let Some(last) = stored.max(self.remembered(job)) else {
            self.remember(job, now);
            if error.is_none() {
                error = self.store.set_last_run(job, now).await.err();
            }
            return (period, error);
        };
        let secs = last.saturating_add(max).saturating_sub(now).clamp(0, max);
        (Duration::from_secs(secs.unsigned_abs()), error)
    }

    /// Records a finished pass at the current time. Call it after every pass, a failed one too.
    /// The time is kept in memory even if the store cannot be written.
    ///
    /// # Errors
    /// Returns [`Error::Store`] if the store cannot be written.
    pub async fn done(&self, job: Job) -> Result<(), Error> {
        let now = (self.now)();
        self.remember(job, now);
        self.store.set_last_run(job, now).await
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::block_on;
    use crate::fakes::FakeScheduleStore;

    const NOW: i64 = 1_718_452_800;
    const PERIOD: Duration = Duration::from_hours(6);

    thread_local!(static CLOCK: Cell<i64> = const { Cell::new(NOW) });

    fn now() -> i64 {
        CLOCK.get()
    }

    fn schedule(store: &FakeScheduleStore) -> Schedule<FakeScheduleStore> {
        CLOCK.set(NOW);
        Schedule::new(store.clone(), now)
    }

    fn stored(store: &FakeScheduleStore, job: Job) -> Option<i64> {
        store.rows.lock().expect("lock").get(job.as_str()).copied()
    }

    fn seed(store: &FakeScheduleStore, job: Job, at: i64) {
        store.rows.lock().expect("lock").insert(job.as_str(), at);
    }

    #[test]
    fn first_start_waits_a_full_period_and_records_it() {
        let store = FakeScheduleStore::default();
        let (wait, error) = block_on(schedule(&store).wait(Job::Refresh, PERIOD));
        assert_eq!((wait, error.is_none()), (PERIOD, true));
        assert_eq!(stored(&store, Job::Refresh), Some(NOW));
    }

    #[test]
    fn restart_before_due_waits_only_the_remainder() {
        let store = FakeScheduleStore::default();
        seed(&store, Job::Refresh, NOW - 3600);
        let (wait, error) = block_on(schedule(&store).wait(Job::Refresh, PERIOD));
        assert_eq!((wait, error.is_none()), (Duration::from_secs(18_000), true));
    }

    #[test]
    fn overdue_restart_runs_at_once() {
        let store = FakeScheduleStore::default();
        seed(&store, Job::Refresh, NOW - 30_000);
        let (wait, _) = block_on(schedule(&store).wait(Job::Refresh, PERIOD));
        assert_eq!(wait, Duration::ZERO);
    }

    #[test]
    fn finished_pass_is_recorded_at_now() {
        let store = FakeScheduleStore::default();
        seed(&store, Job::Refresh, NOW - 30_000);
        let schedule = schedule(&store);
        block_on(schedule.done(Job::Refresh)).expect("done");
        assert_eq!(stored(&store, Job::Refresh), Some(NOW));
        assert_eq!(block_on(schedule.wait(Job::Refresh, PERIOD)).0, PERIOD);
    }

    #[test]
    fn jobs_are_scheduled_independently() {
        let store = FakeScheduleStore::default();
        seed(&store, Job::Refresh, NOW - 30_000);
        let schedule = schedule(&store);
        assert_eq!(block_on(schedule.wait(Job::Search, PERIOD)).0, PERIOD);
        assert_eq!(stored(&store, Job::Refresh), Some(NOW - 30_000));
        assert_eq!(
            block_on(schedule.wait(Job::Refresh, PERIOD)).0,
            Duration::ZERO
        );
    }

    #[test]
    fn movie_refresh_is_scheduled_apart_from_refresh() {
        let store = FakeScheduleStore::default();
        seed(&store, Job::Refresh, NOW - 30_000);
        let schedule = schedule(&store);
        assert_eq!(block_on(schedule.wait(Job::MovieRefresh, PERIOD)).0, PERIOD);
        assert_eq!(stored(&store, Job::MovieRefresh), Some(NOW));
        assert_eq!(stored(&store, Job::Refresh), Some(NOW - 30_000));
        assert_eq!(
            block_on(schedule.wait(Job::Refresh, PERIOD)).0,
            Duration::ZERO
        );
    }

    #[test]
    fn clock_behind_the_record_waits_at_most_one_period() {
        let store = FakeScheduleStore::default();
        seed(&store, Job::Refresh, NOW + 1000);
        let (wait, _) = block_on(schedule(&store).wait(Job::Refresh, PERIOD));
        assert_eq!(wait, PERIOD);
    }

    #[test]
    fn unwritable_store_does_not_rerun_at_once() {
        let store = FakeScheduleStore::default();
        seed(&store, Job::Refresh, NOW - 30_000);
        store.fail_writes.store(true, Ordering::SeqCst);
        let schedule = schedule(&store);
        assert!(matches!(
            block_on(schedule.done(Job::Refresh)),
            Err(Error::Store)
        ));
        assert_eq!(block_on(schedule.wait(Job::Refresh, PERIOD)).0, PERIOD);
    }

    #[test]
    fn unreadable_store_waits_from_the_last_known_run() {
        let store = FakeScheduleStore::default();
        let schedule = schedule(&store);
        block_on(schedule.done(Job::Refresh)).expect("done");
        CLOCK.set(NOW + 3600);
        store.fail_reads.store(true, Ordering::SeqCst);
        let (wait, error) = block_on(schedule.wait(Job::Refresh, PERIOD));
        assert_eq!(wait, Duration::from_secs(18_000));
        assert!(matches!(error, Some(Error::Store)));
    }

    #[test]
    fn failed_read_on_first_start_writes_nothing() {
        let store = FakeScheduleStore::default();
        store.fail_reads.store(true, Ordering::SeqCst);
        let (wait, error) = block_on(schedule(&store).wait(Job::Refresh, PERIOD));
        assert_eq!(wait, PERIOD);
        assert!(matches!(error, Some(Error::Store)));
        store.fail_reads.store(false, Ordering::SeqCst);
        assert!(store.rows.lock().expect("lock").is_empty());
    }

    #[test]
    fn failed_first_write_is_reported() {
        let store = FakeScheduleStore::default();
        store.fail_writes.store(true, Ordering::SeqCst);
        let (wait, error) = block_on(schedule(&store).wait(Job::Refresh, PERIOD));
        assert_eq!(wait, PERIOD);
        assert!(matches!(error, Some(Error::Store)));
    }
}
