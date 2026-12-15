//! Configuration file with per-field environment overrides.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug)]
pub struct Config {
    pub listen: SocketAddr,
    pub database: PathBuf,
    pub web_dir: PathBuf,
    pub admin_username: String,
    pub admin_password_hash: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    listen: Option<String>,
    database: Option<String>,
    web_dir: Option<String>,
    admin: Option<RawAdmin>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAdmin {
    username: Option<String>,
    password_hash: Option<String>,
}

fn field(env: &impl Fn(&str) -> Option<String>, var: &str, file: Option<String>) -> Option<String> {
    env(var).or(file)
}

fn required(
    env: &impl Fn(&str) -> Option<String>,
    var: &str,
    name: &str,
    file: Option<String>,
) -> Result<String, String> {
    field(env, var, file).ok_or_else(|| format!("missing {name} (or {var})"))
}

fn non_empty(
    env: &impl Fn(&str) -> Option<String>,
    var: &str,
    name: &str,
    file: Option<String>,
) -> Result<String, String> {
    let value = required(env, var, name, file)?;
    if value.is_empty() {
        return Err(format!("{name} must not be empty (or {var})"));
    }
    Ok(value)
}

/// Parses the TOML `text`; each field is the env value, else the file value, else the default.
///
/// # Errors
/// Returns a message naming the field when it is missing, empty or malformed.
pub fn parse(text: &str, env: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
    let raw: Raw = toml::from_str(text).map_err(|e| e.to_string())?;
    let admin = raw.admin.unwrap_or(RawAdmin {
        username: None,
        password_hash: None,
    });
    let listen = required(&env, "ENTERTAINARR_LISTEN", "listen", raw.listen)?;
    let listen = listen
        .parse()
        .map_err(|e| format!("invalid listen {listen:?}: {e}"))?;
    Ok(Config {
        listen,
        database: non_empty(&env, "ENTERTAINARR_DATABASE", "database", raw.database)?.into(),
        web_dir: field(&env, "ENTERTAINARR_WEB_DIR", raw.web_dir)
            .unwrap_or_else(|| "web/dist".into())
            .into(),
        admin_username: non_empty(
            &env,
            "ENTERTAINARR_ADMIN_USERNAME",
            "admin.username",
            admin.username,
        )?,
        admin_password_hash: required(
            &env,
            "ENTERTAINARR_ADMIN_PASSWORD_HASH",
            "admin.password_hash",
            admin.password_hash,
        )?,
    })
}

/// Reads and parses the configuration file at `path`.
///
/// # Errors
/// Returns a message if the file cannot be read or is invalid.
pub fn load(path: &Path, env: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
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
password_hash = "$argon2id$file"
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
            c.admin_username.clone(),
            c.admin_password_hash.clone(),
        ]
    }

    const FILE_VALUES: [&str; 5] = [
        "10.0.0.1:8080",
        "/file.db",
        "/file-web",
        "fileadmin",
        "$argon2id$file",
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
            ("ENTERTAINARR_ADMIN_PASSWORD_HASH", "$argon2id$env"),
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
            ("ENTERTAINARR_ADMIN_PASSWORD_HASH", "$argon2id$env"),
        ];
        let c = parse("[admin]\nusername = \"a\"\n", env_of(&env)).expect("parse");
        assert_eq!(c.admin_username, "a");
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
                "password_hash = \"$argon2id$file\"\n",
            ),
        ];
        for (name, line) in lines {
            let text = FULL.replace(line, "");
            let err = parse(&text, env_of(&[])).expect_err(name);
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
        ];
        for text in cases {
            assert!(parse(&text, env_of(&[])).is_err(), "{text}");
        }
        // A typo must fail even when the env supplies the real key.
        let typo = FULL.replace("password_hash", "pasword_hash");
        let env = [("ENTERTAINARR_ADMIN_PASSWORD_HASH", "$argon2id$env")];
        assert!(parse(&typo, env_of(&env)).is_err());
    }

    #[test]
    fn empty_admin_username_is_rejected() {
        let in_file = FULL.replace("fileadmin", "");
        let err = parse(&in_file, env_of(&[])).expect_err("empty in file");
        assert!(err.contains("admin.username"), "{err}");
        let env = [("ENTERTAINARR_ADMIN_USERNAME", "")];
        let err = parse(FULL, env_of(&env)).expect_err("empty in env");
        assert!(err.contains("admin.username"), "{err}");
    }
}
