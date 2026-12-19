//! Configuration file with per-field environment overrides.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use entertainarr_core::{
    AlbumRules, AudioFormat, PasswordHash, ReleaseRules, Resolution, Username,
};
use serde::Deserialize;

/// Why the configuration could not be loaded.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("cannot read {}: {source}", path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    // toml's text quotes source lines and rejected values, which may hold the token.
    #[error("invalid configuration{at}")]
    Toml { at: String },
    #[error("missing {name} (or {var})")]
    Missing {
        name: &'static str,
        var: &'static str,
    },
    #[error("invalid {name} (or {var})")]
    Invalid {
        name: &'static str,
        var: &'static str,
    },
    #[error("{name} must not be empty (or {var})")]
    Empty {
        name: &'static str,
        var: &'static str,
    },
    #[error(
        "set both torrent.username and torrent.password (or ENTERTAINARR_TORRENT_USERNAME and ENTERTAINARR_TORRENT_PASSWORD), or neither"
    )]
    Pair,
    #[error(transparent)]
    Admin(#[from] entertainarr_core::Error),
    #[error("invalid listen {value:?}: {source}")]
    Listen {
        value: String,
        source: std::net::AddrParseError,
    },
}

/// A value that must never reach a log or an error.
pub(crate) struct Secret(String);

impl Secret {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Debug)]
pub(crate) struct Config {
    pub listen: SocketAddr,
    pub database: PathBuf,
    pub web_dir: PathBuf,
    pub admin_username: Username,
    pub admin_password_hash: PasswordHash,
    pub tmdb_base_url: String,
    pub tmdb_access_token: Secret,
    pub musicbrainz_base_url: String,
    pub prowlarr_url: String,
    pub prowlarr_api_key: Secret,
    pub torrent_url: String,
    pub torrent_credentials: Option<(String, Secret)>,
    pub release_rules: ReleaseRules,
    pub album_rules: AlbumRules,
    pub library_tv: PathBuf,
    pub library_movies: PathBuf,
    pub library_music: PathBuf,
    pub search_interval: Duration,
    pub search_spacing: Duration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    listen: Option<String>,
    database: Option<String>,
    web_dir: Option<String>,
    admin: Option<RawAdmin>,
    tmdb: Option<RawTmdb>,
    musicbrainz: Option<RawMusicBrainz>,
    prowlarr: Option<RawProwlarr>,
    torrent: Option<RawTorrent>,
    releases: Option<RawReleases>,
    library: Option<RawLibrary>,
    schedule: Option<RawSchedule>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAdmin {
    username: Option<String>,
    password_hash: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTmdb {
    base_url: Option<String>,
    access_token: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMusicBrainz {
    base_url: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProwlarr {
    url: Option<String>,
    api_key: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTorrent {
    url: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLibrary {
    tv: Option<String>,
    movies: Option<String>,
    music: Option<String>,
}

// Any TOML value, so a wrong type or a negative size reaches our check instead of failing the decode.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReleases {
    preferred_resolution: Option<String>,
    fallback_resolution: Option<String>,
    preferred_audio: Option<String>,
    fallback_audio: Option<String>,
    max_size_mib: Option<toml::Value>,
}

// Any TOML value, so a wrong type or a negative number reaches our check.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSchedule {
    search_interval_secs: Option<toml::Value>,
    search_spacing_secs: Option<toml::Value>,
}

fn toml_error(text: &str, e: &toml::de::Error) -> Error {
    let at = e.span().map_or_else(String::new, |span| {
        let line = text
            .get(..span.start)
            .map_or(1, |head| head.matches('\n').count() + 1);
        format!(" (line {line})")
    });
    Error::Toml { at }
}

fn field(env: &impl Fn(&str) -> Option<String>, var: &str, file: Option<String>) -> Option<String> {
    env(var).or(file)
}

fn required(
    env: &impl Fn(&str) -> Option<String>,
    var: &'static str,
    name: &'static str,
    file: Option<String>,
) -> Result<String, Error> {
    field(env, var, file).ok_or(Error::Missing { name, var })
}

fn non_empty(
    env: &impl Fn(&str) -> Option<String>,
    var: &'static str,
    name: &'static str,
    file: Option<String>,
) -> Result<String, Error> {
    let value = required(env, var, name, file)?;
    if value.is_empty() {
        return Err(Error::Empty { name, var });
    }
    Ok(value)
}

fn secret(
    env: &impl Fn(&str) -> Option<String>,
    var: &'static str,
    name: &'static str,
    file: Option<String>,
) -> Result<Secret, Error> {
    let value = non_empty(env, var, name, file)?;
    if value.trim().is_empty() {
        return Err(Error::Empty { name, var });
    }
    Ok(Secret(value))
}

fn absolute_path(
    env: &impl Fn(&str) -> Option<String>,
    var: &'static str,
    name: &'static str,
    file: Option<String>,
) -> Result<PathBuf, Error> {
    let path = PathBuf::from(non_empty(env, var, name, file)?);
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(Error::Invalid { name, var });
    }
    Ok(path)
}

/// The TV, Movie and music roots, read in that order so the first one missing is the one named.
fn library_roots(
    env: &impl Fn(&str) -> Option<String>,
    library: RawLibrary,
) -> Result<(PathBuf, PathBuf, PathBuf), Error> {
    let tv = absolute_path(env, "ENTERTAINARR_LIBRARY_TV", "library.tv", library.tv)?;
    let movies = absolute_path(
        env,
        "ENTERTAINARR_LIBRARY_MOVIES",
        "library.movies",
        library.movies,
    )?;
    let music = absolute_path(
        env,
        "ENTERTAINARR_LIBRARY_MUSIC",
        "library.music",
        library.music,
    )?;
    Ok((tv, movies, music))
}

fn torrent_credentials(
    env: &impl Fn(&str) -> Option<String>,
    file_username: Option<String>,
    file_password: Option<String>,
) -> Result<Option<(String, Secret)>, Error> {
    let username = field(env, "ENTERTAINARR_TORRENT_USERNAME", file_username);
    let password = field(env, "ENTERTAINARR_TORRENT_PASSWORD", file_password);
    if username.as_deref() == Some("") {
        return Err(Error::Empty {
            name: "torrent.username",
            var: "ENTERTAINARR_TORRENT_USERNAME",
        });
    }
    if password.as_deref() == Some("") {
        return Err(Error::Empty {
            name: "torrent.password",
            var: "ENTERTAINARR_TORRENT_PASSWORD",
        });
    }
    match (username, password) {
        (None, None) => Ok(None),
        (Some(username), Some(password)) => Ok(Some((username, Secret(password)))),
        _ => Err(Error::Pair),
    }
}

fn rule<T>(
    env: &impl Fn(&str) -> Option<String>,
    var: &'static str,
    name: &'static str,
    file: Option<String>,
    default: T,
    parse: fn(&str) -> Option<T>,
) -> Result<T, Error> {
    field(env, var, file).map_or(Ok(default), |value| {
        parse(&value).ok_or(Error::Invalid { name, var })
    })
}

fn max_size(
    env: &impl Fn(&str) -> Option<String>,
    file: Option<&toml::Value>,
    default: u64,
) -> Result<u64, Error> {
    const VAR: &str = "ENTERTAINARR_RELEASES_MAX_SIZE_MIB";
    let mib = match env(VAR) {
        Some(value) => value.parse::<u64>().ok(),
        None => match file {
            Some(toml::Value::Integer(mib)) => u64::try_from(*mib).ok(),
            Some(_) => None,
            None => return Ok(default),
        },
    };
    mib.filter(|mib| *mib > 0)
        .and_then(|mib| mib.checked_mul(1024 * 1024))
        .ok_or(Error::Invalid {
            name: "releases.max_size_mib",
            var: VAR,
        })
}

fn secs(
    env: &impl Fn(&str) -> Option<String>,
    var: &'static str,
    name: &'static str,
    file: Option<&toml::Value>,
    default: u64,
    min: u64,
) -> Result<Duration, Error> {
    let secs = match env(var) {
        Some(value) => value.parse::<u64>().ok(),
        None => match file {
            Some(toml::Value::Integer(secs)) => u64::try_from(*secs).ok(),
            Some(_) => None,
            None => Some(default),
        },
    };
    secs.filter(|secs| *secs >= min)
        .map(Duration::from_secs)
        .ok_or(Error::Invalid { name, var })
}

fn release_rules(
    env: &impl Fn(&str) -> Option<String>,
    raw: RawReleases,
) -> Result<ReleaseRules, Error> {
    let default = ReleaseRules::default();
    Ok(ReleaseRules {
        preferred: rule(
            env,
            "ENTERTAINARR_RELEASES_PREFERRED_RESOLUTION",
            "releases.preferred_resolution",
            raw.preferred_resolution,
            default.preferred,
            Resolution::parse,
        )?,
        fallback: rule(
            env,
            "ENTERTAINARR_RELEASES_FALLBACK_RESOLUTION",
            "releases.fallback_resolution",
            raw.fallback_resolution,
            default.fallback,
            Resolution::parse,
        )?,
        max_size: max_size(env, raw.max_size_mib.as_ref(), default.max_size)?,
    })
}

fn album_rules(
    env: &impl Fn(&str) -> Option<String>,
    preferred: Option<String>,
    fallback: Option<String>,
) -> Result<AlbumRules, Error> {
    let default = AlbumRules::default();
    Ok(AlbumRules {
        preferred: rule(
            env,
            "ENTERTAINARR_RELEASES_PREFERRED_AUDIO",
            "releases.preferred_audio",
            preferred,
            default.preferred,
            AudioFormat::parse,
        )?,
        fallback: rule(
            env,
            "ENTERTAINARR_RELEASES_FALLBACK_AUDIO",
            "releases.fallback_audio",
            fallback,
            default.fallback,
            AudioFormat::parse,
        )?,
    })
}

/// Parses the TOML `text`; each field is the env value, else the file value, else the default.
///
/// # Errors
/// Returns an error naming the field when it is missing, empty or malformed.
pub(crate) fn parse(text: &str, env: impl Fn(&str) -> Option<String>) -> Result<Config, Error> {
    let raw: Raw = toml::from_str(text).map_err(|e| toml_error(text, &e))?;
    let admin = raw.admin.unwrap_or_default();
    let tmdb = raw.tmdb.unwrap_or_default();
    let musicbrainz = raw.musicbrainz.unwrap_or_default();
    let prowlarr = raw.prowlarr.unwrap_or_default();
    let torrent = raw.torrent.unwrap_or_default();
    let library = raw.library.unwrap_or_default();
    let mut releases = raw.releases.unwrap_or_default();
    let preferred_audio = releases.preferred_audio.take();
    let fallback_audio = releases.fallback_audio.take();
    let release_rules = release_rules(&env, releases)?;
    let album_rules = album_rules(&env, preferred_audio, fallback_audio)?;
    let schedule = raw.schedule.unwrap_or_default();
    let search_interval = secs(
        &env,
        "ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS",
        "schedule.search_interval_secs",
        schedule.search_interval_secs.as_ref(),
        21_600,
        1,
    )?;
    let search_spacing = secs(
        &env,
        "ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS",
        "schedule.search_spacing_secs",
        schedule.search_spacing_secs.as_ref(),
        10,
        0,
    )?;
    let access_token = secret(
        &env,
        "ENTERTAINARR_TMDB_ACCESS_TOKEN",
        "tmdb.access_token",
        tmdb.access_token,
    )?;
    let prowlarr_url = non_empty(
        &env,
        "ENTERTAINARR_PROWLARR_URL",
        "prowlarr.url",
        prowlarr.url,
    )?;
    let prowlarr_api_key = secret(
        &env,
        "ENTERTAINARR_PROWLARR_API_KEY",
        "prowlarr.api_key",
        prowlarr.api_key,
    )?;
    let torrent_url = non_empty(&env, "ENTERTAINARR_TORRENT_URL", "torrent.url", torrent.url)?;
    let (library_tv, library_movies, library_music) = library_roots(&env, library)?;
    let listen = required(&env, "ENTERTAINARR_LISTEN", "listen", raw.listen)?;
    let listen = listen.parse().map_err(|source| Error::Listen {
        value: listen,
        source,
    })?;
    Ok(Config {
        listen,
        database: non_empty(&env, "ENTERTAINARR_DATABASE", "database", raw.database)?.into(),
        web_dir: field(&env, "ENTERTAINARR_WEB_DIR", raw.web_dir)
            .unwrap_or_else(|| "web/dist".into())
            .into(),
        admin_username: Username::new(non_empty(
            &env,
            "ENTERTAINARR_ADMIN_USERNAME",
            "admin.username",
            admin.username,
        )?)?,
        admin_password_hash: PasswordHash::new(required(
            &env,
            "ENTERTAINARR_ADMIN_PASSWORD_HASH",
            "admin.password_hash",
            admin.password_hash,
        )?)?,
        tmdb_base_url: field(&env, "ENTERTAINARR_TMDB_BASE_URL", tmdb.base_url)
            .unwrap_or_else(|| "https://api.themoviedb.org".into()),
        tmdb_access_token: access_token,
        musicbrainz_base_url: field(
            &env,
            "ENTERTAINARR_MUSICBRAINZ_BASE_URL",
            musicbrainz.base_url,
        )
        .unwrap_or_else(|| "https://musicbrainz.org".into()),
        prowlarr_url,
        prowlarr_api_key,
        torrent_url,
        torrent_credentials: torrent_credentials(&env, torrent.username, torrent.password)?,
        release_rules,
        album_rules,
        library_tv,
        library_movies,
        library_music,
        search_interval,
        search_spacing,
    })
}

/// Reads and parses the configuration file at `path`.
///
/// # Errors
/// Returns an error if the file cannot be read or is invalid.
pub(crate) fn load(path: &Path, env: impl Fn(&str) -> Option<String>) -> Result<Config, Error> {
    let text = std::fs::read_to_string(path).map_err(|source| Error::Read {
        path: path.to_owned(),
        source,
    })?;
    parse(&text, env)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENV_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$LSjgqvhPdN1Yaann/g1CGQ$yUGOAdYthgCFHZA1e9toHk0Bnt49f/+LYsuYaWLoPjM";

    const FULL: &str = r#"
listen = "10.0.0.1:8080"
database = "/file.db"
web_dir = "/file-web"
library = { tv = "/file-tv", movies = "/file-movies", music = "/file-music" }

[tmdb]
base_url = "http://file-tmdb"
access_token = "file-token-123"

[musicbrainz]
base_url = "http://file-musicbrainz"

[prowlarr]
url = "http://file-prowlarr"
api_key = "file-prowlarr-key"

[torrent]
url = "http://file-torrent"
username = "file-user"
password = "file-pass-789"

[admin]
username = "fileadmin"
password_hash = "$argon2id$v=19$m=19456,t=2,p=1$aSg8DG1HRO8CmJXNUgPKvg$/FkRGBM/7+HXVu5ytXOVG67QKDcw3kaN7xlvZ/RysD4"
"#;

    fn env_of<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        |k| {
            vars.iter()
                .find(|(name, _)| *name == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    fn summary(c: &Config) -> [String; 16] {
        let (user, password) = c.torrent_credentials.as_ref().expect("credentials");
        [
            c.listen.to_string(),
            c.database.display().to_string(),
            c.web_dir.display().to_string(),
            c.admin_username.as_str().to_owned(),
            c.admin_password_hash.as_str().to_owned(),
            c.tmdb_base_url.clone(),
            c.tmdb_access_token.as_str().to_owned(),
            c.prowlarr_url.clone(),
            c.prowlarr_api_key.as_str().to_owned(),
            c.torrent_url.clone(),
            user.clone(),
            password.as_str().to_owned(),
            c.library_tv.display().to_string(),
            c.library_movies.display().to_string(),
            c.musicbrainz_base_url.clone(),
            c.library_music.display().to_string(),
        ]
    }

    const FILE_VALUES: [&str; 16] = [
        "10.0.0.1:8080",
        "/file.db",
        "/file-web",
        "fileadmin",
        "$argon2id$v=19$m=19456,t=2,p=1$aSg8DG1HRO8CmJXNUgPKvg$/FkRGBM/7+HXVu5ytXOVG67QKDcw3kaN7xlvZ/RysD4",
        "http://file-tmdb",
        "file-token-123",
        "http://file-prowlarr",
        "file-prowlarr-key",
        "http://file-torrent",
        "file-user",
        "file-pass-789",
        "/file-tv",
        "/file-movies",
        "http://file-musicbrainz",
        "/file-music",
    ];

    #[test]
    fn file_only() {
        let c = parse(FULL, env_of(&[])).expect("parse");
        assert_eq!(summary(&c), FILE_VALUES.map(String::from));
    }

    #[test]
    fn config_debug_redacts_secrets() {
        let c = parse(FULL, env_of(&[])).expect("parse");
        let debug = format!("{c:?}");
        assert!(!debug.contains(FILE_VALUES[8]), "api key leaked: {debug}");
        assert!(!debug.contains(FILE_VALUES[11]), "password leaked: {debug}");
        assert!(!debug.contains(FILE_VALUES[4]), "hash leaked: {debug}");
        assert!(!debug.contains(FILE_VALUES[6]), "token leaked: {debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn each_override_independently() {
        let rows = [
            ("ENTERTAINARR_LISTEN", "127.0.0.1:9"),
            ("ENTERTAINARR_DATABASE", "/env.db"),
            ("ENTERTAINARR_WEB_DIR", "/env-web"),
            ("ENTERTAINARR_ADMIN_USERNAME", "envadmin"),
            ("ENTERTAINARR_ADMIN_PASSWORD_HASH", ENV_HASH),
            ("ENTERTAINARR_TMDB_BASE_URL", "http://env-tmdb"),
            ("ENTERTAINARR_TMDB_ACCESS_TOKEN", "env-token-456"),
            ("ENTERTAINARR_PROWLARR_URL", "http://env-prowlarr"),
            ("ENTERTAINARR_PROWLARR_API_KEY", "env-prowlarr-key"),
            ("ENTERTAINARR_TORRENT_URL", "http://env-torrent"),
            ("ENTERTAINARR_TORRENT_USERNAME", "env-user"),
            ("ENTERTAINARR_TORRENT_PASSWORD", "env-pass"),
            ("ENTERTAINARR_LIBRARY_TV", "/env-tv"),
            ("ENTERTAINARR_LIBRARY_MOVIES", "/env-movies"),
            (
                "ENTERTAINARR_MUSICBRAINZ_BASE_URL",
                "http://env-musicbrainz",
            ),
            ("ENTERTAINARR_LIBRARY_MUSIC", "/env-music"),
        ];
        for (i, row) in rows.iter().enumerate() {
            let c = parse(FULL, env_of(&[*row])).expect("parse");
            let mut want = FILE_VALUES.map(String::from);
            want[i] = row.1.to_owned();
            assert_eq!(summary(&c), want, "{}", row.0);
        }
    }

    #[test]
    fn env_supplies_missing_keys() {
        let env = [
            ("ENTERTAINARR_LISTEN", "127.0.0.1:9"),
            ("ENTERTAINARR_DATABASE", "/env.db"),
            ("ENTERTAINARR_ADMIN_PASSWORD_HASH", ENV_HASH),
            ("ENTERTAINARR_TMDB_ACCESS_TOKEN", "env-token-456"),
            ("ENTERTAINARR_PROWLARR_URL", "http://p"),
            ("ENTERTAINARR_PROWLARR_API_KEY", "k"),
            ("ENTERTAINARR_TORRENT_URL", "http://t"),
            ("ENTERTAINARR_LIBRARY_TV", "/env-tv"),
            ("ENTERTAINARR_LIBRARY_MOVIES", "/env-movies"),
            ("ENTERTAINARR_LIBRARY_MUSIC", "/env-music"),
        ];
        let c = parse("[admin]\nusername = \"a\"\n", env_of(&env)).expect("parse");
        assert_eq!(c.admin_username.as_str(), "a");
        assert_eq!(c.tmdb_access_token.as_str(), "env-token-456");
        assert_eq!(c.database, PathBuf::from("/env.db"));
        assert_eq!(c.library_tv, PathBuf::from("/env-tv"));
        assert_eq!(c.library_movies, PathBuf::from("/env-movies"));
        assert_eq!(c.library_music, PathBuf::from("/env-music"));
    }

    #[test]
    fn missing_required() {
        let lines = [
            ("listen", "listen = \"10.0.0.1:8080\"\n"),
            ("database", "database = \"/file.db\"\n"),
            ("tmdb.access_token", "access_token = \"file-token-123\"\n"),
            ("prowlarr.url", "url = \"http://file-prowlarr\"\n"),
            ("prowlarr.api_key", "api_key = \"file-prowlarr-key\"\n"),
            ("torrent.url", "url = \"http://file-torrent\"\n"),
            ("library.tv", "tv = \"/file-tv\", "),
            ("library.movies", ", movies = \"/file-movies\""),
            ("library.music", ", music = \"/file-music\""),
            ("admin.username", "username = \"fileadmin\"\n"),
            (
                "admin.password_hash",
                "password_hash = \"$argon2id$v=19$m=19456,t=2,p=1$aSg8DG1HRO8CmJXNUgPKvg$/FkRGBM/7+HXVu5ytXOVG67QKDcw3kaN7xlvZ/RysD4\"\n",
            ),
        ];
        for (name, line) in lines {
            let text = FULL.replace(line, "");
            let err = parse(&text, env_of(&[])).expect_err(name);
            let err = err.to_string();
            assert!(err.contains(name), "{name}: {err}");
        }
    }

    #[test]
    fn library_root_must_be_absolute() {
        let rows = [
            ("library.tv", "ENTERTAINARR_LIBRARY_TV", "/file-tv"),
            (
                "library.movies",
                "ENTERTAINARR_LIBRARY_MOVIES",
                "/file-movies",
            ),
            ("library.music", "ENTERTAINARR_LIBRARY_MUSIC", "/file-music"),
        ];
        for bad in ["relative/root", "/srv/../root"] {
            for (name, var, file) in rows {
                let in_file = FULL.replace(file, bad);
                let env = [(var, bad)];
                for (text, env) in [(in_file.as_str(), &[][..]), (FULL, &env[..])] {
                    let err = parse(text, env_of(env)).expect_err("relative root");
                    assert!(matches!(err, Error::Invalid { .. }), "{err:?}");
                    assert!(err.to_string().contains(name), "{err}");
                    for shown in [err.to_string(), format!("{err:?}")] {
                        assert!(!shown.contains(bad), "{shown}");
                    }
                }
            }
        }
        parse(&FULL.replace("/file-tv", "/file..tv"), env_of(&[])).expect("dots in a name");
    }

    #[test]
    fn defaults() {
        let text = FULL
            .replace("web_dir = \"/file-web\"\n", "")
            .replace("base_url = \"http://file-tmdb\"\n", "")
            .replace("base_url = \"http://file-musicbrainz\"\n", "");
        let c = parse(&text, env_of(&[])).expect("parse");
        assert_eq!(c.web_dir, PathBuf::from("web/dist"));
        assert_eq!(c.tmdb_base_url, "https://api.themoviedb.org");
        assert_eq!(c.musicbrainz_base_url, "https://musicbrainz.org");
    }

    const RELEASES: &str = "\n[releases]\npreferred_resolution = \"2160p\"\nfallback_resolution = \"1080p\"\nmax_size_mib = 4096\n";

    fn rules(c: &Config) -> (String, String, u64) {
        let r = &c.release_rules;
        (r.preferred.to_string(), r.fallback.to_string(), r.max_size)
    }

    #[test]
    fn releases_default_to_1080p_720p_2048_mib() {
        let c = parse(FULL, env_of(&[])).expect("parse");
        assert_eq!(rules(&c), ("1080p".into(), "720p".into(), 2_147_483_648));
    }

    #[test]
    fn release_rules_from_file_and_env() {
        let text = format!("{FULL}{RELEASES}");
        let c = parse(&text, env_of(&[])).expect("parse");
        let file = ("2160p".to_owned(), "1080p".to_owned(), 4_294_967_296);
        assert_eq!(rules(&c), file);
        let rows = [
            ("ENTERTAINARR_RELEASES_PREFERRED_RESOLUTION", "720p"),
            ("ENTERTAINARR_RELEASES_FALLBACK_RESOLUTION", "480p"),
            ("ENTERTAINARR_RELEASES_MAX_SIZE_MIB", "1"),
        ];
        let wants = [
            ("720p".to_owned(), file.1.clone(), file.2),
            (file.0.clone(), "480p".to_owned(), file.2),
            (file.0.clone(), file.1.clone(), 1_048_576),
        ];
        for (row, want) in rows.iter().zip(wants) {
            let c = parse(&text, env_of(&[*row])).expect("parse");
            assert_eq!(rules(&c), want, "{}", row.0);
        }
    }

    #[test]
    fn invalid_release_rules_name_the_key() {
        let file_rows = [
            (
                "releases.preferred_resolution",
                "preferred_resolution = \"1080\"",
            ),
            (
                "releases.fallback_resolution",
                "fallback_resolution = \"720\"",
            ),
            ("releases.preferred_audio", "preferred_audio = \"ogg\""),
            ("releases.fallback_audio", "fallback_audio = \"mp3\""),
            ("releases.max_size_mib", "max_size_mib = 0"),
            ("releases.max_size_mib", "max_size_mib = -1"),
            ("releases.max_size_mib", "max_size_mib = 1.5"),
            ("releases.max_size_mib", "max_size_mib = \"2048\""),
            (
                "releases.max_size_mib",
                "max_size_mib = 9223372036854775807",
            ),
        ];
        let env_rows = [
            (
                "releases.max_size_mib",
                "ENTERTAINARR_RELEASES_MAX_SIZE_MIB",
                "abc",
            ),
            (
                "releases.max_size_mib",
                "ENTERTAINARR_RELEASES_MAX_SIZE_MIB",
                "0",
            ),
            (
                "releases.max_size_mib",
                "ENTERTAINARR_RELEASES_MAX_SIZE_MIB",
                "18446744073709551615",
            ),
            (
                "releases.preferred_resolution",
                "ENTERTAINARR_RELEASES_PREFERRED_RESOLUTION",
                "1080",
            ),
            (
                "releases.fallback_resolution",
                "ENTERTAINARR_RELEASES_FALLBACK_RESOLUTION",
                "1080",
            ),
            (
                "releases.preferred_audio",
                "ENTERTAINARR_RELEASES_PREFERRED_AUDIO",
                "ogg",
            ),
            (
                "releases.fallback_audio",
                "ENTERTAINARR_RELEASES_FALLBACK_AUDIO",
                "mp3-v0",
            ),
        ];
        let mut cases = Vec::new();
        for (name, line) in file_rows {
            let text = format!("{FULL}\n[releases]\n{line}\n");
            let value = line
                .split(" = ")
                .nth(1)
                .unwrap_or_default()
                .trim_matches('"')
                .to_owned();
            cases.push((name, text, vec![], value));
        }
        for (name, var, value) in env_rows {
            cases.push((name, FULL.to_owned(), vec![(var, value)], value.to_owned()));
        }
        for (name, text, env, value) in cases {
            let err = parse(&text, env_of(&env)).expect_err(name);
            assert!(
                matches!(err, Error::Invalid { .. }),
                "{name} {value}: {err:?}"
            );
            assert!(err.to_string().contains(name), "{err}");
            for shown in [err.to_string(), format!("{err:?}")] {
                assert!(!shown.contains(&value), "{shown}");
            }
        }
    }

    fn audio(c: &Config) -> (AudioFormat, AudioFormat) {
        (c.album_rules.preferred, c.album_rules.fallback)
    }

    #[test]
    fn album_rules_default_to_flac_then_mp3_320() {
        let c = parse(FULL, env_of(&[])).expect("parse");
        assert_eq!(audio(&c), (AudioFormat::Flac, AudioFormat::Mp3At320));
    }

    #[test]
    fn album_rules_from_file_and_env() {
        let text = format!(
            "{FULL}\n[releases]\npreferred_audio = \"mp3-320\"\nfallback_audio = \"flac\"\n"
        );
        let c = parse(&text, env_of(&[])).expect("parse");
        assert_eq!(audio(&c), (AudioFormat::Mp3At320, AudioFormat::Flac));
        let rows = [
            (
                "ENTERTAINARR_RELEASES_PREFERRED_AUDIO",
                "flac",
                (AudioFormat::Flac, AudioFormat::Flac),
            ),
            (
                "ENTERTAINARR_RELEASES_FALLBACK_AUDIO",
                "mp3-320",
                (AudioFormat::Mp3At320, AudioFormat::Mp3At320),
            ),
        ];
        for (var, value, want) in rows {
            let c = parse(&text, env_of(&[(var, value)])).expect("parse");
            assert_eq!(audio(&c), want, "{var}");
        }
    }

    fn schedule(c: &Config) -> (u64, u64) {
        (c.search_interval.as_secs(), c.search_spacing.as_secs())
    }

    #[test]
    fn schedule_defaults_and_overrides() {
        let c = parse(FULL, env_of(&[])).expect("parse");
        assert_eq!(schedule(&c), (21_600, 10));
        let text =
            format!("{FULL}\n[schedule]\nsearch_interval_secs = 60\nsearch_spacing_secs = 0\n");
        let c = parse(&text, env_of(&[])).expect("parse");
        assert_eq!(schedule(&c), (60, 0));
        let env = [
            ("ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS", "120"),
            ("ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS", "3"),
        ];
        let c = parse(&text, env_of(&env)).expect("parse");
        assert_eq!(schedule(&c), (120, 3));
    }

    #[test]
    fn invalid_schedule_values_are_refused() {
        const INTERVAL: &str = "ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS";
        const SPACING: &str = "ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS";
        let interval = "schedule.search_interval_secs";
        let spacing = "schedule.search_spacing_secs";
        let file_rows = [
            (interval, "search_interval_secs = 0"),
            (interval, "search_interval_secs = -1"),
            (interval, "search_interval_secs = \"x\""),
            (interval, "search_interval_secs = 1.5"),
            (spacing, "search_spacing_secs = -1"),
        ];
        let env_rows = [
            (interval, INTERVAL, "0"),
            (interval, INTERVAL, "x"),
            (spacing, SPACING, "-1"),
        ];
        let mut cases = Vec::new();
        for (name, line) in file_rows {
            cases.push((name, format!("{FULL}\n[schedule]\n{line}\n"), vec![]));
        }
        for (name, var, value) in env_rows {
            cases.push((name, FULL.to_owned(), vec![(var, value)]));
        }
        for (name, text, env) in cases {
            let err = parse(&text, env_of(&env)).expect_err(name);
            assert!(matches!(err, Error::Invalid { .. }), "{name}: {err:?}");
            assert!(err.to_string().contains(name), "{err}");
        }
        let zero = format!("{FULL}\n[schedule]\nsearch_spacing_secs = 0\n");
        assert_eq!(schedule(&parse(&zero, env_of(&[])).expect("parse")).1, 0);
        let env = [(SPACING, "0")];
        assert_eq!(schedule(&parse(FULL, env_of(&env)).expect("parse")).1, 0);
    }

    #[test]
    fn malformed_and_unknown() {
        let cases = [
            FULL.replace("10.0.0.1:8080", "nope"),
            FULL.replace("/file.db", ""),
            format!("colour = 1\n{FULL}"),
            FULL.replace("password_hash", "pasword_hash"),
            FULL.replace("$argon2id$v=19$m=19456,t=2,p=1$aSg8DG1HRO8CmJXNUgPKvg$/FkRGBM/7+HXVu5ytXOVG67QKDcw3kaN7xlvZ/RysD4", "not-a-hash"),
        ];
        for text in cases {
            assert!(parse(&text, env_of(&[])).is_err(), "{text}");
        }
        let unknown_releases_key = format!("{FULL}\n[releases]\ncolour = 1\n");
        let err = parse(&unknown_releases_key, env_of(&[])).expect_err("unknown releases key");
        assert!(matches!(err, Error::Toml { .. }), "{err:?}");
        let unknown_tmdb_key = FULL.replace("[tmdb]\n", "[tmdb]\ncolour = 1\n");
        let err = parse(&unknown_tmdb_key, env_of(&[])).expect_err("unknown tmdb key");
        assert!(matches!(err, Error::Toml { .. }), "{err:?}");
        let unknown_musicbrainz_key =
            FULL.replace("[musicbrainz]\n", "[musicbrainz]\ncolour = 1\n");
        let err =
            parse(&unknown_musicbrainz_key, env_of(&[])).expect_err("unknown musicbrainz key");
        assert!(matches!(err, Error::Toml { .. }), "{err:?}");
        // A typo must fail even when the env supplies the real key.
        let typo = FULL.replace("password_hash", "pasword_hash");
        let env = [("ENTERTAINARR_ADMIN_PASSWORD_HASH", ENV_HASH)];
        assert!(parse(&typo, env_of(&env)).is_err());
    }

    #[test]
    fn empty_tmdb_token_is_rejected() {
        let in_file = FULL.replace("file-token-123", "");
        let err = parse(&in_file, env_of(&[]))
            .expect_err("empty in file")
            .to_string();
        assert!(err.contains("tmdb.access_token"), "{err}");
        assert!(err.contains("must not be empty"), "{err}");
        let env = [("ENTERTAINARR_TMDB_ACCESS_TOKEN", "")];
        let err = parse(FULL, env_of(&env))
            .expect_err("empty in env")
            .to_string();
        assert!(err.contains("ENTERTAINARR_TMDB_ACCESS_TOKEN"), "{err}");
        assert!(err.contains("must not be empty"), "{err}");
        let blank_in_file = FULL.replace("file-token-123", "  \t ");
        let env_blank = [("ENTERTAINARR_TMDB_ACCESS_TOKEN", "  ")];
        for (text, env) in [(blank_in_file.as_str(), &[][..]), (FULL, &env_blank[..])] {
            let err = parse(text, env_of(env))
                .expect_err("blank token")
                .to_string();
            assert!(err.contains("tmdb.access_token"), "{err}");
            assert!(err.contains("must not be empty"), "{err}");
        }
    }

    #[test]
    fn malformed_config_does_not_echo_the_token() {
        for text in [
            "listen = \"x\"\ntmdb = { access_token = \"leak-marker-42\" ",
            "listen = \"x\"\ntmdb = \"leak-marker-42\"\n",
        ] {
            let err = parse(text, env_of(&[])).expect_err("malformed");
            for shown in [err.to_string(), format!("{err:?}")] {
                assert!(!shown.contains("leak-marker-42"), "{shown}");
            }
            assert!(err.to_string().contains("line 2"), "{err}");
        }
    }

    const NO_CREDENTIALS: &str = "username = \"file-user\"\npassword = \"file-pass-789\"\n";

    #[test]
    fn torrent_credentials_are_optional_as_a_pair() {
        let file_less = FULL.replace(NO_CREDENTIALS, "");
        let user = ("ENTERTAINARR_TORRENT_USERNAME", "env-user");
        let password = ("ENTERTAINARR_TORRENT_PASSWORD", "env-pass");
        let cases = [
            (FULL, vec![], Some(("file-user", "file-pass-789"))),
            (file_less.as_str(), vec![], None),
            (
                file_less.as_str(),
                vec![user, password],
                Some(("env-user", "env-pass")),
            ),
            (FULL, vec![password], Some(("file-user", "env-pass"))),
        ];
        for (text, env, want) in cases {
            let c = parse(text, env_of(&env)).expect("parse");
            let got = c
                .torrent_credentials
                .as_ref()
                .map(|(u, p)| (u.as_str(), p.as_str()));
            assert_eq!(got, want, "{env:?}");
        }
    }

    #[test]
    fn half_set_torrent_credentials_are_refused_without_values() {
        let only_user = FULL.replace("password = \"file-pass-789\"\n", "");
        let only_password = FULL.replace("username = \"file-user\"\n", "");
        let no_credentials = FULL.replace(NO_CREDENTIALS, "");
        let user = [("ENTERTAINARR_TORRENT_USERNAME", "env-user-marker")];
        let password = [("ENTERTAINARR_TORRENT_PASSWORD", "env-pass-marker")];
        let cases = [
            (only_user, vec![]),
            (only_password, vec![]),
            (no_credentials.clone(), user.to_vec()),
            (no_credentials, password.to_vec()),
        ];
        for (text, env) in cases {
            let err = parse(&text, env_of(&env)).expect_err("half pair");
            assert!(matches!(err, Error::Pair), "{err:?}");
            for shown in [err.to_string(), format!("{err:?}")] {
                for value in [
                    "file-user",
                    "file-pass-789",
                    "env-user-marker",
                    "env-pass-marker",
                ] {
                    assert!(!shown.contains(value), "{shown}");
                }
            }
        }
    }

    #[test]
    fn blank_prowlarr_key_is_rejected() {
        let blank_env = [("ENTERTAINARR_PROWLARR_API_KEY", " \t")];
        for (text, env) in [
            (FULL.replace("file-prowlarr-key", ""), &[][..]),
            (FULL.replace("file-prowlarr-key", "  "), &[][..]),
            (FULL.to_owned(), &blank_env[..]),
        ] {
            let err = parse(&text, env_of(env))
                .expect_err("blank key")
                .to_string();
            assert!(err.contains("prowlarr.api_key"), "{err}");
            assert!(err.contains("must not be empty"), "{err}");
        }
    }

    #[test]
    fn empty_torrent_username_when_set_is_rejected() {
        let in_file = FULL.replace("\"file-user\"", "\"\"");
        let env = [("ENTERTAINARR_TORRENT_USERNAME", "")];
        for (text, env) in [(in_file.as_str(), &[][..]), (FULL, &env[..])] {
            let err = parse(text, env_of(env))
                .expect_err("empty username")
                .to_string();
            assert!(err.contains("torrent.username"), "{err}");
        }
    }

    #[test]
    fn empty_torrent_password_when_set_is_rejected() {
        let in_file = FULL.replace("\"file-pass-789\"", "\"\"");
        let env = [("ENTERTAINARR_TORRENT_PASSWORD", "")];
        for (text, env) in [(in_file.as_str(), &[][..]), (FULL, &env[..])] {
            let err = parse(text, env_of(env))
                .expect_err("empty password")
                .to_string();
            assert!(err.contains("torrent.password"), "{err}");
        }
    }

    #[test]
    fn empty_admin_username_is_rejected() {
        let in_file = FULL.replace("fileadmin", "");
        let err = parse(&in_file, env_of(&[]))
            .expect_err("empty in file")
            .to_string();
        assert!(err.contains("admin.username"), "{err}");
        let env = [("ENTERTAINARR_ADMIN_USERNAME", "")];
        let err = parse(FULL, env_of(&env))
            .expect_err("empty in env")
            .to_string();
        assert!(err.contains("admin.username"), "{err}");
    }
}
