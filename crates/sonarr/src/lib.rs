//! sonarr adapter for the core `SonarrSource` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::collections::HashMap;
use std::time::Duration;

use entertainarr_core::{
    EpisodeNumber, Error as CoreError, SeasonNumber, SonarrFile, SonarrShow, SonarrSource, TvdbId,
};
use reqwest::header::HeaderValue;
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;

const TIMEOUT: Duration = Duration::from_secs(30);

/// The HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Error(#[from] reqwest::Error);

/// Reads series and their Episode files from the sonarr each call names; it keeps no key.
#[derive(Debug)]
pub struct Sonarr {
    client: reqwest::Client,
}

impl Sonarr {
    /// # Errors
    /// Returns an error if the HTTP client cannot be built.
    pub fn new() -> Result<Self, Error> {
        Self::with_timeout(TIMEOUT)
    }

    fn with_timeout(timeout: Duration) -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
        })
    }

    async fn get<T: DeserializeOwned>(
        &self,
        base: &str,
        key: &HeaderValue,
        path: &str,
    ) -> Result<T, CoreError> {
        let response = self
            .client
            .get(format!("{base}{path}"))
            .header("x-api-key", key.clone())
            .send()
            .await
            .map_err(|_| CoreError::Sonarr)?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(CoreError::SonarrRefused),
            status if !status.is_success() => Err(CoreError::Sonarr),
            _ => response.json().await.map_err(|_| CoreError::Sonarr),
        }
    }
}

impl SonarrSource for Sonarr {
    async fn shows(&self, url: &str, api_key: &str) -> Result<Vec<SonarrShow>, CoreError> {
        let parsed = Url::parse(url).map_err(|_| CoreError::InvalidSonarr)?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(CoreError::InvalidSonarr);
        }
        let mut key = HeaderValue::from_str(api_key).map_err(|_| CoreError::InvalidSonarr)?;
        key.set_sensitive(true);
        let base = parsed.as_str().trim_end_matches('/');
        let list: Vec<Series> = self.get(base, &key, "/api/v3/series").await?;
        let mut shows = Vec::with_capacity(list.len());
        for series in list {
            let episodes: Vec<EpisodeResource> = self
                .get(
                    base,
                    &key,
                    &format!("/api/v3/episode?seriesId={}", series.id),
                )
                .await?;
            let files: Vec<FileResource> = self
                .get(
                    base,
                    &key,
                    &format!("/api/v3/episodefile?seriesId={}", series.id),
                )
                .await?;
            let paths: HashMap<u32, Option<String>> =
                files.into_iter().map(|file| (file.id, file.path)).collect();
            shows.push(SonarrShow {
                title: series.title,
                tvdb_id: TvdbId::new(series.tvdb_id),
                files: episodes
                    .into_iter()
                    .filter(|episode| episode.has_file)
                    .map(|episode| SonarrFile {
                        season: SeasonNumber::new(episode.season_number),
                        number: EpisodeNumber::new(episode.episode_number),
                        path: paths.get(&episode.episode_file_id).cloned().flatten(),
                    })
                    .collect(),
            });
        }
        Ok(shows)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Series {
    id: u32,
    title: String,
    #[serde(default)]
    tvdb_id: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpisodeResource {
    season_number: u16,
    episode_number: u16,
    has_file: bool,
    #[serde(default)]
    episode_file_id: u32,
}

#[derive(Deserialize)]
struct FileResource {
    id: u32,
    path: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::*;

    const KEY: &str = "test-key-not-a-real-one";
    const STEP: Duration = Duration::from_secs(5);
    const ONE_SERIES: &str = r#"[{"id":1,"title":"Solo","tvdbId":5}]"#;
    const TWO_SERIES: &str =
        r#"[{"id":1,"title":"Zulu","tvdbId":81189},{"id":2,"title":"Alpha","tvdbId":0}]"#;
    const ZULU_EPISODES: &str = r#"[
        {"seasonNumber":0,"episodeNumber":1,"hasFile":true,"episodeFileId":5},
        {"seasonNumber":1,"episodeNumber":1,"hasFile":true,"episodeFileId":10},
        {"seasonNumber":1,"episodeNumber":2,"hasFile":true,"episodeFileId":10},
        {"seasonNumber":1,"episodeNumber":3,"hasFile":false,"episodeFileId":0},
        {"seasonNumber":1,"episodeNumber":4,"hasFile":false,"episodeFileId":11},
        {"seasonNumber":2,"episodeNumber":1,"hasFile":true,"episodeFileId":12}
    ]"#;
    const ZULU_FILES: &str = r#"[
        {"id":12,"path":"/tv/Zulu/S02E01.mkv"},
        {"id":11,"path":"/tv/Zulu/S01E04.mkv"},
        {"id":10,"path":"/tv/Zulu/S01E01-E02.mkv"},
        {"id":5,"path":"/tv/Zulu/Specials/S00E01.mkv"}
    ]"#;
    const ALPHA_EPISODES: &str =
        r#"[{"seasonNumber":1,"episodeNumber":1,"hasFile":true,"episodeFileId":20}]"#;
    const ALPHA_FILES: &str = r#"[{"id":20,"path":"/tv/Alpha/S01E01.mkv"}]"#;
    const GAMMA_EPISODES: &str = r#"[
        {"seasonNumber":1,"episodeNumber":1,"hasFile":true,"episodeFileId":30},
        {"seasonNumber":1,"episodeNumber":2,"hasFile":true,"episodeFileId":31},
        {"seasonNumber":1,"episodeNumber":3,"hasFile":true},
        {"seasonNumber":1,"episodeNumber":4,"hasFile":true,"episodeFileId":32}
    ]"#;
    const GAMMA_FILES: &str = r#"[{"id":31,"path":null},{"id":32,"path":"/tv/Gamma/S01E04.mkv"}]"#;

    type Reply = (u16, String);

    struct Stub {
        base_url: String,
        heads: Arc<Mutex<Vec<String>>>,
        task: JoinHandle<()>,
    }

    fn reply(status: u16, body: &str) -> Reply {
        (status, body.to_owned())
    }

    async fn within<T>(fut: impl Future<Output = T>) -> T {
        timeout(STEP, fut).await.expect("timed out")
    }

    async fn read_head(stream: &mut TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            assert!(buf.len() <= 8192, "header too large");
            let n = within(stream.read(&mut chunk)).await.expect("read");
            assert!(n > 0, "closed before the end of the headers");
            buf.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8(buf).expect("utf8")
    }

    async fn serve(listener: TcpListener, replies: Vec<Reply>, heads: Arc<Mutex<Vec<String>>>) {
        for (status, body) in replies {
            let (mut stream, _) = within(listener.accept()).await.expect("accept");
            let head = read_head(&mut stream).await;
            heads.lock().expect("lock").push(head);
            let (location, body) = if status == 302 {
                (format!("Location: {body}\r\n"), String::new())
            } else {
                (String::new(), body)
            };
            let response = format!(
                "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{location}\r\n{body}",
                body.len()
            );
            within(stream.write_all(response.as_bytes()))
                .await
                .expect("write");
            within(stream.shutdown()).await.expect("shutdown");
        }
    }

    async fn stub(replies: Vec<Reply>) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let heads = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn(serve(listener, replies, Arc::clone(&heads)));
        Stub {
            base_url,
            heads,
            task,
        }
    }

    impl Stub {
        async fn finish(self) -> Vec<String> {
            within(self.task).await.expect("stub task");
            self.heads.lock().expect("lock").clone()
        }

        fn abort(self) -> Vec<String> {
            self.task.abort();
            self.heads.lock().expect("lock").clone()
        }
    }

    async fn closed_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    }

    fn host_port(url: &str) -> &str {
        url.split_once("://").expect("scheme").1
    }

    fn target(head: &str) -> &str {
        head.lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .expect("request target")
    }

    fn has_key(head: &str) -> bool {
        head.lines().skip(1).any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("x-api-key") && value.trim() == KEY
            })
        })
    }

    async fn shows(url: &str, key: &str) -> Result<Vec<SonarrShow>, CoreError> {
        within(Sonarr::new().expect("client").shows(url, key)).await
    }

    fn file(season: u16, number: u16, path: Option<&str>) -> SonarrFile {
        SonarrFile {
            season: SeasonNumber::new(season),
            number: EpisodeNumber::new(number),
            path: path.map(str::to_owned),
        }
    }

    fn assert_clean(name: &str, result: &Result<Vec<SonarrShow>, CoreError>, host_port: &str) {
        let error = result.as_ref().expect_err(name);
        let text = format!("{error} {error:?}");
        assert!(!text.contains(KEY), "{name}: {text}");
        assert!(!text.contains(host_port), "{name}: {text}");
    }

    #[tokio::test]
    async fn series_carry_the_episodes_sonarr_has_files_for() {
        let stub = stub(vec![
            reply(200, TWO_SERIES),
            reply(200, ZULU_EPISODES),
            reply(200, ZULU_FILES),
            reply(200, ALPHA_EPISODES),
            reply(200, ALPHA_FILES),
        ])
        .await;
        let found = shows(&stub.base_url, KEY).await.expect("shows");
        let expected = [
            SonarrShow {
                title: "Zulu".to_owned(),
                tvdb_id: TvdbId::new(81189),
                files: vec![
                    file(0, 1, Some("/tv/Zulu/Specials/S00E01.mkv")),
                    file(1, 1, Some("/tv/Zulu/S01E01-E02.mkv")),
                    file(1, 2, Some("/tv/Zulu/S01E01-E02.mkv")),
                    file(2, 1, Some("/tv/Zulu/S02E01.mkv")),
                ],
            },
            SonarrShow {
                title: "Alpha".to_owned(),
                tvdb_id: None,
                files: vec![file(1, 1, Some("/tv/Alpha/S01E01.mkv"))],
            },
        ];
        assert_eq!(found, expected);
        let heads = stub.finish().await;
        let targets: Vec<_> = heads.iter().map(|head| target(head)).collect();
        assert_eq!(
            targets,
            [
                "/api/v3/series",
                "/api/v3/episode?seriesId=1",
                "/api/v3/episodefile?seriesId=1",
                "/api/v3/episode?seriesId=2",
                "/api/v3/episodefile?seriesId=2",
            ]
        );
    }

    #[tokio::test]
    async fn episode_whose_file_is_missing_has_no_path() {
        let stub = stub(vec![
            reply(200, r#"[{"id":3,"title":"Gamma"}]"#),
            reply(200, GAMMA_EPISODES),
            reply(200, GAMMA_FILES),
        ])
        .await;
        let found = shows(&stub.base_url, KEY).await.expect("shows");
        let expected = [SonarrShow {
            title: "Gamma".to_owned(),
            tvdb_id: None,
            files: vec![
                file(1, 1, None),
                file(1, 2, None),
                file(1, 3, None),
                file(1, 4, Some("/tv/Gamma/S01E04.mkv")),
            ],
        }];
        assert_eq!(found, expected);
        stub.finish().await;
    }

    #[tokio::test]
    async fn api_key_goes_in_the_header_only() {
        let stub = stub(vec![
            reply(200, ONE_SERIES),
            reply(200, "[]"),
            reply(200, "[]"),
        ])
        .await;
        let url = format!("{}/sonarr/", stub.base_url);
        shows(&url, KEY).await.expect("shows");
        let heads = stub.finish().await;
        for head in &heads {
            assert!(has_key(head), "{head}");
            let lowered = target(head).to_lowercase();
            assert!(!target(head).contains(KEY), "{head}");
            assert!(!lowered.contains("apikey"), "{head}");
        }
        let targets: Vec<_> = heads.iter().map(|head| target(head)).collect();
        assert_eq!(
            targets,
            [
                "/sonarr/api/v3/series",
                "/sonarr/api/v3/episode?seriesId=1",
                "/sonarr/api/v3/episodefile?seriesId=1",
            ]
        );
    }

    #[tokio::test]
    async fn failures_name_no_secret() {
        let rows: [(&str, Vec<Reply>, bool); 7] = [
            ("401", vec![reply(401, "[]")], true),
            ("403", vec![reply(403, "[]")], true),
            ("500", vec![reply(500, "[]")], false),
            ("404", vec![reply(404, "[]")], false),
            ("not json", vec![reply(200, "not json")], false),
            (
                "episode 500",
                vec![reply(200, ONE_SERIES), reply(500, "[]"), reply(200, "[]")],
                false,
            ),
            (
                "file 401",
                vec![reply(200, ONE_SERIES), reply(200, "[]"), reply(401, "[]")],
                true,
            ),
        ];
        for (name, replies, refused) in rows {
            let stub = stub(replies).await;
            let result = shows(&stub.base_url, KEY).await;
            let host_port = host_port(&stub.base_url).to_owned();
            stub.abort();
            let as_expected = if refused {
                matches!(result, Err(CoreError::SonarrRefused))
            } else {
                matches!(result, Err(CoreError::Sonarr))
            };
            assert!(as_expected, "{name}: {result:?}");
            assert_clean(name, &result, &host_port);
        }

        let other = stub(vec![reply(200, "[]")]).await;
        let location = format!("{}/api/v3/series", other.base_url);
        let stub = stub(vec![(302, location)]).await;
        let result = shows(&stub.base_url, KEY).await;
        assert!(matches!(result, Err(CoreError::Sonarr)), "redirect");
        assert_clean("redirect", &result, host_port(&stub.base_url));
        stub.abort();
        assert!(other.heads.lock().expect("lock").is_empty(), "redirect");
        other.abort();

        let closed = closed_url().await;
        let result = shows(&closed, KEY).await;
        assert!(matches!(result, Err(CoreError::Sonarr)), "closed");
        assert_clean("closed", &result, host_port(&closed));
    }

    #[tokio::test]
    async fn invalid_address_or_key_is_refused_before_any_request() {
        let closed = closed_url().await;
        let ftp = format!("ftp://{}", host_port(&closed));
        let query = format!("{closed}/?apikey={KEY}");
        let fragment = format!("{closed}/#x");
        let rows = [
            (ftp.as_str(), KEY),
            ("http://", KEY),
            ("not a url", KEY),
            (closed.as_str(), "a\nb"),
            (query.as_str(), KEY),
            (fragment.as_str(), KEY),
        ];
        for (url, key) in rows {
            let result = shows(url, key).await;
            assert!(
                matches!(result, Err(CoreError::InvalidSonarr)),
                "{url} {key:?}"
            );
            let text = format!("{result:?}");
            assert!(!text.contains(KEY), "{text}");
        }
        let https = format!("https://{}", host_port(&closed));
        let result = shows(&https, KEY).await;
        assert!(matches!(result, Err(CoreError::Sonarr)), "https decoy");
    }

    #[tokio::test]
    async fn hung_sonarr_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let hold = tokio::spawn(async move {
            let _held = listener.accept().await;
            tokio::time::sleep(STEP * 2).await;
        });
        let sonarr = Sonarr::with_timeout(Duration::from_millis(200)).expect("client");
        let result = within(sonarr.shows(&base_url, KEY)).await;
        assert!(matches!(result, Err(CoreError::Sonarr)));
        hold.abort();
    }
}
