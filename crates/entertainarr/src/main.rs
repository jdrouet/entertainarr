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
    Admin, Auth, Downloads, EpisodeImports, Error, IMPORT_INTERVAL_SECS, Subscriptions, Watching,
    hash_password,
};
use entertainarr_http::router;
use entertainarr_library::DiskLibrary;
use entertainarr_prowlarr::Prowlarr;
use entertainarr_qbittorrent::QBittorrent;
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

#[expect(
    clippy::print_stderr,
    reason = "the listen address and a failed import pass are the binary's only log lines"
)]
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("hash-password") {
        return print_password_hash();
    }
    let path = std::env::var("ENTERTAINARR_CONFIG").unwrap_or_else(|_| "entertainarr.toml".into());
    let config = config::load(&PathBuf::from(path), |k| std::env::var(k).ok())?;
    let admin = Admin::new(config.admin_username, config.admin_password_hash);
    let store = Sqlite::open(&config.database).await?;
    let auth = Arc::new(Auth::new(admin, store.clone(), fill_random, now));
    let tmdb = Tmdb::new(&config.tmdb_base_url, config.tmdb_access_token.as_str())?;
    let prowlarr = Prowlarr::new(&config.prowlarr_url, config.prowlarr_api_key.as_str())
        .map_err(|e| format!("prowlarr: {e}"))?;
    let credentials = config
        .torrent_credentials
        .as_ref()
        .map(|(user, password)| (user.as_str(), password.as_str()));
    let qbittorrent =
        QBittorrent::new(&config.torrent_url, credentials).map_err(|e| format!("torrent: {e}"))?;
    let import_client =
        QBittorrent::new(&config.torrent_url, credentials).map_err(|e| format!("torrent: {e}"))?;
    let imports = EpisodeImports::new(
        store.clone(),
        import_client,
        DiskLibrary::new(config.library_tv),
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
    let subscriptions = Arc::new(Subscriptions::new(tmdb, store, Arc::clone(&downloads)));
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_secs(IMPORT_INTERVAL_SECS));
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            if let Err(e) = imports.run().await {
                eprintln!("import: {e}");
            }
        }
    });
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    eprintln!("listening on {}", listener.local_addr()?);
    axum::serve(
        listener,
        router(auth, subscriptions, downloads, watching, &config.web_dir),
    )
    .await?;
    Ok(())
}
