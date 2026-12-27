#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

mod config;

use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use entertainarr_core::{
    AccessTokens, Admin, AlbumDownloads, AlbumImports, Artists, Auth, Downloads, EpisodeImports,
    Error, IMPORT_INTERVAL_SECS, Job, LibraryScan, LidarrMigration, LostDownloads, MovieDownloads,
    MovieImports, MovieWatching, Movies, Pause, REFRESH_INTERVAL_SECS, RadarrMigration, Schedule,
    ScheduleStore, SonarrMigration, Subscriptions, Watching, follow_downloads, hash_password,
    search_wanted,
};
use entertainarr_http::router;
use entertainarr_library::{DiskLibrary, DiskTags};
use entertainarr_lidarr::Lidarr;
use entertainarr_musicbrainz::MusicBrainz;
use entertainarr_prowlarr::Prowlarr;
use entertainarr_qbittorrent::QBittorrent;
use entertainarr_radarr::Radarr;
use entertainarr_sonarr::Sonarr;
use entertainarr_sqlite::Sqlite;
use entertainarr_tmdb::Tmdb;
use tokio::time::MissedTickBehavior;

fn fill_random(buf: &mut [u8]) -> Result<(), Error> {
    getrandom::fill(buf).map_err(|_| Error::Entropy)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

#[expect(
    clippy::print_stdout,
    reason = "the hash-password subcommand writes the hash to stdout"
)]
fn print_password_hash() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let password = input.strip_suffix('\n').unwrap_or(&input);
    if password.is_empty() {
        return Err("password must not be empty".into());
    }
    let mut salt = [0u8; 16];
    fill_random(&mut salt)?;
    println!("{}", hash_password(password, &salt)?.as_str());
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), String> {
    // Report the message text, not the error's Debug form.
    run().await.map_err(|e| e.to_string())
}

#[derive(Clone, Copy)]
struct Spacing(Duration);

impl Pause for Spacing {
    async fn pause(&self) {
        tokio::time::sleep(self.0).await;
    }
}

#[expect(
    clippy::print_stderr,
    reason = "the listen address and failed import and scheduled passes are the binary's only log lines"
)]
async fn scheduled<S, F, Fut>(schedule: Arc<Schedule<S>>, job: Job, period: Duration, mut pass: F)
where
    S: ScheduleStore,
    F: FnMut() -> Fut,
    Fut: Future<Output = Vec<Error>>,
{
    let name = job.as_str();
    loop {
        let (delay, error) = schedule.wait(job, period).await;
        if let Some(e) = error {
            eprintln!("{name}: {e}");
        }
        tokio::time::sleep(delay).await;
        for e in pass().await {
            eprintln!("{name}: {e}");
        }
        if let Err(e) = schedule.done(job).await {
            eprintln!("{name}: {e}");
        }
    }
}

fn new_prowlarr(config: &config::Config) -> Result<Prowlarr, String> {
    Prowlarr::new(&config.prowlarr_url, config.prowlarr_api_key.as_str())
        .map_err(|e| format!("prowlarr: {e}"))
}

fn new_torrent(config: &config::Config) -> Result<QBittorrent, String> {
    let credentials = config
        .torrent_credentials
        .as_ref()
        .map(|(user, password)| (user.as_str(), password.as_str()));
    QBittorrent::new(&config.torrent_url, credentials).map_err(|e| format!("torrent: {e}"))
}

fn new_movie_downloads(
    config: &config::Config,
    store: &Sqlite,
) -> Result<Arc<MovieDownloads<Sqlite, Prowlarr, QBittorrent>>, String> {
    Ok(Arc::new(MovieDownloads::new(
        store.clone(),
        new_prowlarr(config)?,
        new_torrent(config)?,
        config.release_rules,
        now,
    )))
}

fn spawn_schedules(
    schedule: Arc<Schedule<Sqlite>>,
    subscriptions: &Arc<Subscriptions<Tmdb, Sqlite, Prowlarr, QBittorrent>>,
    movies: &Arc<Movies<Tmdb, Sqlite, Prowlarr, QBittorrent, Spacing>>,
    artists: &Arc<Artists<MusicBrainz, Sqlite>>,
) {
    tokio::spawn(scheduled(
        Arc::clone(&schedule),
        Job::Refresh,
        Duration::from_secs(REFRESH_INTERVAL_SECS),
        {
            let subscriptions = Arc::clone(subscriptions);
            move || {
                let subscriptions = Arc::clone(&subscriptions);
                async move { subscriptions.refresh().await.err().into_iter().collect() }
            }
        },
    ));
    tokio::spawn(scheduled(
        Arc::clone(&schedule),
        Job::MovieRefresh,
        Duration::from_secs(REFRESH_INTERVAL_SECS),
        {
            let movies = Arc::clone(movies);
            move || {
                let movies = Arc::clone(&movies);
                async move { movies.refresh_all().await }
            }
        },
    ));
    tokio::spawn(scheduled(
        schedule,
        Job::ArtistRefresh,
        Duration::from_secs(REFRESH_INTERVAL_SECS),
        {
            let artists = Arc::clone(artists);
            move || {
                let artists = Arc::clone(&artists);
                async move { artists.refresh().await.err().into_iter().collect() }
            }
        },
    ));
}

fn spawn_search(
    schedule: Arc<Schedule<Sqlite>>,
    downloads: &Arc<Downloads<Sqlite, Prowlarr, QBittorrent>>,
    movie_downloads: &Arc<MovieDownloads<Sqlite, Prowlarr, QBittorrent>>,
    album_downloads: &Arc<AlbumDownloads<Sqlite, Prowlarr, QBittorrent>>,
    (search_interval, spacing): (Duration, Spacing),
) {
    tokio::spawn(scheduled(schedule, Job::Search, search_interval, {
        let downloads = Arc::clone(downloads);
        let movie_downloads = Arc::clone(movie_downloads);
        let album_downloads = Arc::clone(album_downloads);
        move || {
            let downloads = Arc::clone(&downloads);
            let movie_downloads = Arc::clone(&movie_downloads);
            let album_downloads = Arc::clone(&album_downloads);
            async move { search_wanted(&downloads, &movie_downloads, &album_downloads, &spacing).await }
        }
    }));
}

#[expect(
    clippy::print_stderr,
    reason = "failed import passes are logged, like the scheduled ones"
)]
fn spawn_imports(
    lost: LostDownloads<Sqlite, QBittorrent>,
    imports: EpisodeImports<Sqlite, QBittorrent, DiskLibrary>,
    movie_imports: MovieImports<Sqlite, QBittorrent, DiskLibrary>,
    album_imports: AlbumImports<Sqlite, QBittorrent, DiskLibrary, DiskTags, MusicBrainz>,
) {
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_secs(IMPORT_INTERVAL_SECS));
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            for e in follow_downloads(&lost, &imports, &movie_imports, &album_imports).await {
                eprintln!("import: {e}");
            }
        }
    });
}

#[expect(
    clippy::print_stderr,
    reason = "the listen address is the binary's only log line outside the passes"
)]
#[expect(
    clippy::too_many_lines,
    reason = "the composition root wires every adapter once"
)]
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("hash-password") {
        return print_password_hash();
    }
    let path = std::env::var("ENTERTAINARR_CONFIG").unwrap_or_else(|_| "entertainarr.toml".into());
    let config = config::load(&PathBuf::from(path), |k| std::env::var(k).ok())?;
    let prowlarr = new_prowlarr(&config)?;
    let qbittorrent = new_torrent(&config)?;
    let import_client = new_torrent(&config)?;
    let movie_import_client = new_torrent(&config)?;
    let album_import_client = new_torrent(&config)?;
    let lost_client = new_torrent(&config)?;
    let store = Sqlite::open(&config.database).await?;
    let movie_downloads = new_movie_downloads(&config, &store)?;
    let album_downloads = Arc::new(AlbumDownloads::new(
        store.clone(),
        new_prowlarr(&config)?,
        new_torrent(&config)?,
        config.album_rules,
        now,
    ));
    let admin = Admin::new(config.admin_username, config.admin_password_hash);
    let schedule = Arc::new(Schedule::new(store.clone(), now));
    let auth = Arc::new(Auth::new(admin, store.clone(), fill_random, now));
    let access_tokens = Arc::new(AccessTokens::new(store.clone(), fill_random, now));
    let tmdb = Tmdb::new(&config.tmdb_base_url, config.tmdb_access_token.as_str())?;
    let tmdb_movies = Tmdb::new(&config.tmdb_base_url, config.tmdb_access_token.as_str())?;
    let musicbrainz = MusicBrainz::new(&config.musicbrainz_base_url)?;
    let sonarr_migration = Arc::new(SonarrMigration::new(
        Tmdb::new(&config.tmdb_base_url, config.tmdb_access_token.as_str())?,
        store.clone(),
        Sonarr::new()?,
        config.library_tv.clone(),
    ));
    let radarr_migration = Arc::new(RadarrMigration::new(
        Tmdb::new(&config.tmdb_base_url, config.tmdb_access_token.as_str())?,
        store.clone(),
        Radarr::new()?,
        config.library_movies.clone(),
    ));
    let lidarr_migration = Arc::new(LidarrMigration::new(
        musicbrainz.clone(),
        store.clone(),
        Lidarr::new()?,
        config.library_music.clone(),
    ));
    let library_scan = Arc::new(LibraryScan::new(
        Tmdb::new(&config.tmdb_base_url, config.tmdb_access_token.as_str())?,
        store.clone(),
        DiskLibrary::new(config.library_tv.clone()),
        config.library_tv.clone(),
        now,
    ));
    let lost = LostDownloads::new(store.clone(), lost_client, now);
    let imports = EpisodeImports::new(
        store.clone(),
        import_client,
        DiskLibrary::new(config.library_tv),
    );
    let movie_imports = MovieImports::new(
        store.clone(),
        movie_import_client,
        DiskLibrary::new(config.library_movies),
    );
    let album_imports = AlbumImports::new(
        store.clone(),
        album_import_client,
        DiskLibrary::new(config.library_music),
        DiskTags,
        musicbrainz.clone(),
    );
    let downloads = Arc::new(Downloads::new(
        store.clone(),
        prowlarr,
        qbittorrent,
        config.release_rules,
        now,
    ));
    let watching = Arc::new(Watching::new(
        store.clone(),
        store.clone(),
        Arc::clone(&downloads),
        now,
    ));
    let movies = Arc::new(Movies::new(
        tmdb_movies,
        store.clone(),
        Arc::clone(&movie_downloads),
        Spacing(config.search_spacing),
    ));
    let movie_watching = Arc::new(MovieWatching::new(
        store.clone(),
        store.clone(),
        Arc::clone(&movie_downloads),
        now,
    ));
    let artists = Arc::new(Artists::new(musicbrainz, store.clone()));
    let subscriptions = Arc::new(Subscriptions::new(tmdb, store, Arc::clone(&downloads), now));
    spawn_search(
        Arc::clone(&schedule),
        &downloads,
        &movie_downloads,
        &album_downloads,
        (config.search_interval, Spacing(config.search_spacing)),
    );
    spawn_schedules(schedule, &subscriptions, &movies, &artists);
    spawn_imports(lost, imports, movie_imports, album_imports);
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    eprintln!("listening on {}", listener.local_addr()?);
    axum::serve(
        listener,
        router(
            auth,
            access_tokens,
            subscriptions,
            movies,
            artists,
            movie_watching,
            downloads,
            watching,
            sonarr_migration,
            radarr_migration,
            lidarr_migration,
            library_scan,
            &config.web_dir,
        ),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const BASE: i64 = 1_718_452_800;
    const PERIOD: Duration = Duration::from_secs(60);
    const PASS: Duration = Duration::from_secs(10);
    const EPSILON: Duration = Duration::from_millis(1);
    const ALMOST_PERIOD: Duration = Duration::from_millis(59_998);

    thread_local!(static START: Cell<Option<tokio::time::Instant>> = const { Cell::new(None) });

    // Follows paused tokio time, so the first-start and done records differ.
    fn clock() -> i64 {
        let start = START.get().expect("clock started");
        BASE + i64::try_from(start.elapsed().as_secs()).expect("small")
    }

    #[derive(Clone, Default)]
    struct Writes(Arc<Mutex<Vec<(Job, i64)>>>);

    impl ScheduleStore for Writes {
        async fn last_run(&self, job: Job) -> Result<Option<i64>, Error> {
            tokio::task::yield_now().await;
            let writes = self.0.lock().expect("lock");
            Ok(writes.iter().rev().find(|w| w.0 == job).map(|w| w.1))
        }
        async fn set_last_run(&self, job: Job, at: i64) -> Result<(), Error> {
            tokio::task::yield_now().await;
            self.0.lock().expect("lock").push((job, at));
            Ok(())
        }
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    async fn records_pass_before_waiting_again(outcome: fn() -> Vec<Error>) {
        START.set(Some(tokio::time::Instant::now()));
        let store = Writes::default();
        let passes = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&passes);
        tokio::spawn(scheduled(
            Arc::new(Schedule::new(store.clone(), clock)),
            Job::Refresh,
            PERIOD,
            move || {
                counted.fetch_add(1, Ordering::SeqCst);
                async move {
                    tokio::time::sleep(PASS).await;
                    outcome()
                }
            },
        ));
        settle().await;
        tokio::time::advance(PERIOD + EPSILON).await;
        settle().await;
        tokio::time::advance(PASS).await;
        settle().await;
        assert_eq!(
            *store.0.lock().expect("lock"),
            [(Job::Refresh, BASE), (Job::Refresh, BASE + 70)]
        );
        assert_eq!(passes.load(Ordering::SeqCst), 1);
        tokio::time::advance(ALMOST_PERIOD).await;
        settle().await;
        assert_eq!(passes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn scheduled_records_successful_pass_before_waiting_again() {
        records_pass_before_waiting_again(Vec::new).await;
    }

    #[tokio::test(start_paused = true)]
    async fn spacing_pauses_for_its_duration() {
        let start = tokio::time::Instant::now();
        Spacing(Duration::from_secs(10)).pause().await;
        assert_eq!(start.elapsed(), Duration::from_secs(10));
    }

    #[tokio::test(start_paused = true)]
    async fn scheduled_records_failed_pass_before_waiting_again() {
        records_pass_before_waiting_again(|| vec![Error::Store]).await;
    }
}
