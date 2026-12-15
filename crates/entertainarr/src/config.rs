//! Configuration file with per-field environment overrides.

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
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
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

#[derive(Debug)]
pub(crate) struct Config {
    pub listen: SocketAddr,
    pub database: PathBuf,
    pub web_dir: PathBuf,
    pub admin_username: Username,
    pub admin_password_hash: PasswordHash,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    listen: Option<String>,
    database: Option<String>,
    web_dir: Option<String>,
    admin: Option<RawAdmin>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAdmin {
    username: Option<String>,
    password_hash: Option<String>,
}

const USERNAME_VAR: &str = "ENTERTAINARR_ADMIN_USERNAME";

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
    let raw: Raw = toml::from_str(text)?;
    let admin = raw.admin.unwrap_or_default();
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
        admin_username: Username::new(required(
            &env,
            USERNAME_VAR,
            "admin.username",
            admin.username,
        )?)
        .map_err(|_| Error::Empty {
            name: "admin.username",
            var: USERNAME_VAR,
        })?,
        admin_password_hash: PasswordHash::new(required(
            &env,
            "ENTERTAINARR_ADMIN_PASSWORD_HASH",
            "admin.password_hash",
            admin.password_hash,
        )?)?,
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

    const FULL: &str = r#"
listen = "10.0.0.1:8080"
database = "/file.db"
web_dir = "/file-web"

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

    fn summary(c: &Config) -> [String; 5] {
        [
            c.listen.to_string(),
            c.database.display().to_string(),
            c.web_dir.display().to_string(),
            c.admin_username.as_str().to_owned(),
            c.admin_password_hash.as_str().to_owned(),
        ]
    }

    const FILE_VALUES: [&str; 5] = [
        "10.0.0.1:8080",
        "/file.db",
        "/file-web",
        "fileadmin",
        "$argon2id$v=19$m=19456,t=2,p=1$aSg8DG1HRO8CmJXNUgPKvg$/FkRGBM/7+HXVu5ytXOVG67QKDcw3kaN7xlvZ/RysD4",
    ];

    #[test]
    fn file_only() {
        let c = parse(FULL, env_of(&[])).expect("parse");
        assert_eq!(summary(&c), FILE_VALUES.map(String::from));
    }

    #[test]
    fn each_override_independently() {
        let rows = [
            ("ENTERTAINARR_LISTEN", "127.0.0.1:9"),
            ("ENTERTAINARR_DATABASE", "/env.db"),
            ("ENTERTAINARR_WEB_DIR", "/env-web"),
            ("ENTERTAINARR_ADMIN_USERNAME", "envadmin"),
            (
                "ENTERTAINARR_ADMIN_PASSWORD_HASH",
                "$argon2id$v=19$m=19456,t=2,p=1$LSjgqvhPdN1Yaann/g1CGQ$yUGOAdYthgCFHZA1e9toHk0Bnt49f/+LYsuYaWLoPjM",
            ),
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
            (
                "ENTERTAINARR_ADMIN_PASSWORD_HASH",
                "$argon2id$v=19$m=19456,t=2,p=1$LSjgqvhPdN1Yaann/g1CGQ$yUGOAdYthgCFHZA1e9toHk0Bnt49f/+LYsuYaWLoPjM",
            ),
        ];
        let c = parse("[admin]\nusername = \"a\"\n", env_of(&env)).expect("parse");
        assert_eq!(c.admin_username.as_str(), "a");
        assert_eq!(c.database, PathBuf::from("/env.db"));
    }

    #[test]
    fn missing_required() {
        let lines = [
            ("listen", "listen = \"10.0.0.1:8080\"\n"),
            ("database", "database = \"/file.db\"\n"),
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
    fn web_dir_default() {
        let text = FULL.replace("web_dir = \"/file-web\"\n", "");
        let c = parse(&text, env_of(&[])).expect("parse");
        assert_eq!(c.web_dir, PathBuf::from("web/dist"));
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
        // A typo must fail even when the env supplies the real key.
        let typo = FULL.replace("password_hash", "pasword_hash");
        let env = [(
            "ENTERTAINARR_ADMIN_PASSWORD_HASH",
            "$argon2id$v=19$m=19456,t=2,p=1$LSjgqvhPdN1Yaann/g1CGQ$yUGOAdYthgCFHZA1e9toHk0Bnt49f/+LYsuYaWLoPjM",
        )];
        assert!(parse(&typo, env_of(&env)).is_err());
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
