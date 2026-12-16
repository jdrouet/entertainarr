//! Configuration file with per-field environment overrides.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use entertainarr_core::{PasswordHash, Username};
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
    #[error("{name} must not be empty (or {var})")]
    Empty {
        name: &'static str,
        var: &'static str,
    },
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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    listen: Option<String>,
    database: Option<String>,
    web_dir: Option<String>,
    admin: Option<RawAdmin>,
    tmdb: Option<RawTmdb>,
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

/// Parses the TOML `text`; each field is the env value, else the file value, else the default.
///
/// # Errors
/// Returns an error naming the field when it is missing, empty or malformed.
pub(crate) fn parse(text: &str, env: impl Fn(&str) -> Option<String>) -> Result<Config, Error> {
    let raw: Raw = toml::from_str(text).map_err(|e| toml_error(text, &e))?;
    let admin = raw.admin.unwrap_or_default();
    let tmdb = raw.tmdb.unwrap_or_default();
    let access_token = non_empty(
        &env,
        "ENTERTAINARR_TMDB_ACCESS_TOKEN",
        "tmdb.access_token",
        tmdb.access_token,
    )?;
    if access_token.trim().is_empty() {
        return Err(Error::Empty {
            name: "tmdb.access_token",
            var: "ENTERTAINARR_TMDB_ACCESS_TOKEN",
        });
    }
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
        tmdb_access_token: Secret(access_token),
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

[tmdb]
base_url = "http://file-tmdb"
access_token = "file-token-123"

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

    fn summary(c: &Config) -> [String; 7] {
        [
            c.listen.to_string(),
            c.database.display().to_string(),
            c.web_dir.display().to_string(),
            c.admin_username.as_str().to_owned(),
            c.admin_password_hash.as_str().to_owned(),
            c.tmdb_base_url.clone(),
            c.tmdb_access_token.as_str().to_owned(),
        ]
    }

    const FILE_VALUES: [&str; 7] = [
        "10.0.0.1:8080",
        "/file.db",
        "/file-web",
        "fileadmin",
        "$argon2id$v=19$m=19456,t=2,p=1$aSg8DG1HRO8CmJXNUgPKvg$/FkRGBM/7+HXVu5ytXOVG67QKDcw3kaN7xlvZ/RysD4",
        "http://file-tmdb",
        "file-token-123",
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
        ];
        let c = parse("[admin]\nusername = \"a\"\n", env_of(&env)).expect("parse");
        assert_eq!(c.admin_username.as_str(), "a");
        assert_eq!(c.tmdb_access_token.as_str(), "env-token-456");
        assert_eq!(c.database, PathBuf::from("/env.db"));
    }

    #[test]
    fn missing_required() {
        let lines = [
            ("listen", "listen = \"10.0.0.1:8080\"\n"),
            ("database", "database = \"/file.db\"\n"),
            ("tmdb.access_token", "access_token = \"file-token-123\"\n"),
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
    fn defaults() {
        let text = FULL
            .replace("web_dir = \"/file-web\"\n", "")
            .replace("base_url = \"http://file-tmdb\"\n", "");
        let c = parse(&text, env_of(&[])).expect("parse");
        assert_eq!(c.web_dir, PathBuf::from("web/dist"));
        assert_eq!(c.tmdb_base_url, "https://api.themoviedb.org");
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
        let unknown_tmdb_key = FULL.replace("[tmdb]\n", "[tmdb]\ncolour = 1\n");
        let err = parse(&unknown_tmdb_key, env_of(&[])).expect_err("unknown tmdb key");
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
