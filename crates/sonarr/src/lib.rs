//! sonarr adapter for the core `SonarrSource` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::time::Duration;

use entertainarr_core::{Error as CoreError, SonarrShow, SonarrSource, TvdbId};
use reqwest::header::HeaderValue;
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;

const TIMEOUT: Duration = Duration::from_secs(30);

/// The HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Error(#[from] reqwest::Error);

/// Reads the series of the sonarr each call names; it keeps no key.
/// Episode files are not read yet, so every series comes with none.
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
        Ok(list
            .into_iter()
            .map(|series| SonarrShow {
                title: series.title,
                tvdb_id: TvdbId::new(series.tvdb_id),
                files: Vec::new(),
            })
            .collect())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Series {
    title: String,
    #[serde(default)]
    tvdb_id: u32,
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

    fn assert_clean(name: &str, result: &Result<Vec<SonarrShow>, CoreError>, host_port: &str) {
        let error = result.as_ref().expect_err(name);
        let text = format!("{error} {error:?}");
        assert!(!text.contains(KEY), "{name}: {text}");
        assert!(!text.contains(host_port), "{name}: {text}");
    }

    #[tokio::test]
    async fn series_come_in_sonarr_order_with_their_tvdb_id() {
        let stub = stub(vec![reply(
            200,
            r#"[{"id":1,"title":"Zulu","tvdbId":81189},{"id":2,"title":"Alpha","tvdbId":0},{"id":3,"title":"Gamma"}]"#,
        )])
        .await;
        let found = shows(&stub.base_url, KEY).await.expect("shows");
        let expected = [
            SonarrShow {
                title: "Zulu".to_owned(),
                tvdb_id: TvdbId::new(81189),
                files: vec![],
            },
            SonarrShow {
                title: "Alpha".to_owned(),
                tvdb_id: None,
                files: vec![],
            },
            SonarrShow {
                title: "Gamma".to_owned(),
                tvdb_id: None,
                files: vec![],
            },
        ];
        assert_eq!(found, expected);
        let heads = stub.finish().await;
        let targets: Vec<_> = heads.iter().map(|head| target(head)).collect();
        assert_eq!(targets, ["/api/v3/series"]);
    }

    #[tokio::test]
    async fn api_key_goes_in_the_header_only() {
        let stub = stub(vec![reply(200, ONE_SERIES)]).await;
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
        assert_eq!(targets, ["/sonarr/api/v3/series"]);
    }

    #[tokio::test]
    async fn failures_name_no_secret() {
        let rows: [(&str, Vec<Reply>, bool); 5] = [
            ("401", vec![reply(401, "[]")], true),
            ("403", vec![reply(403, "[]")], true),
            ("500", vec![reply(500, "[]")], false),
            ("404", vec![reply(404, "[]")], false),
            ("not json", vec![reply(200, "not json")], false),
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
