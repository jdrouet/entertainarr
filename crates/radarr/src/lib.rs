//! radarr adapter for the core `RadarrSource` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::time::Duration;

use entertainarr_core::{Error as CoreError, RadarrMovie, RadarrSource, TmdbId};
use reqwest::header::HeaderValue;
use reqwest::{StatusCode, Url};
use serde::Deserialize;

const TIMEOUT: Duration = Duration::from_secs(30);

/// The HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Error(#[from] reqwest::Error);

/// Reads movies and their files from the radarr each call names; it keeps no key.
#[derive(Debug)]
pub struct Radarr {
    client: reqwest::Client,
}

impl Radarr {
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
}

impl RadarrSource for Radarr {
    async fn movies(&self, url: &str, api_key: &str) -> Result<Vec<RadarrMovie>, CoreError> {
        let parsed = Url::parse(url).map_err(|_| CoreError::InvalidRadarr)?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(CoreError::InvalidRadarr);
        }
        let mut key = HeaderValue::from_str(api_key).map_err(|_| CoreError::InvalidRadarr)?;
        key.set_sensitive(true);
        let base = parsed.as_str().trim_end_matches('/');
        let response = self
            .client
            .get(format!("{base}/api/v3/movie"))
            .header("x-api-key", key)
            .send()
            .await
            .map_err(|_| CoreError::Radarr)?;
        let list: Vec<MovieResource> = match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(CoreError::RadarrRefused);
            }
            status if !status.is_success() => return Err(CoreError::Radarr),
            _ => response.json().await.map_err(|_| CoreError::Radarr)?,
        };
        Ok(list
            .into_iter()
            .map(|movie| RadarrMovie {
                title: movie.title.unwrap_or_default(),
                tmdb_id: TmdbId::new(movie.tmdb_id),
                has_file: movie.has_file == Some(true) || movie.movie_file.is_some(),
                path: movie.movie_file.and_then(|file| file.path),
            })
            .collect())
    }
}

// radarr omits null fields, so an absent field reads as its default.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MovieResource {
    title: Option<String>,
    #[serde(default)]
    tmdb_id: u32,
    has_file: Option<bool>,
    movie_file: Option<MovieFileResource>,
}

#[derive(Deserialize)]
struct MovieFileResource {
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
    const FOUR_MOVIES: &str = r#"[
        {"title":"Zulu","tmdbId":603,"hasFile":true,"movieFile":{"path":"/movies/Zulu/z.mkv"}},
        {"title":"Mike","tmdbId":550},
        {"hasFile":true,"movieFile":{"path":"/movies/x.mkv"}},
        {"title":"Alpha","tmdbId":0,"hasFile":false}
    ]"#;
    const FILE_SHAPES: &str = r#"[
        {"title":"A","tmdbId":1,"hasFile":true},
        {"title":"B","tmdbId":2,"movieFile":{"path":"/movies/b.mkv"}},
        {"title":"C","tmdbId":3,"hasFile":true,"movieFile":{"path":null}},
        {"title":"D","tmdbId":4,"hasFile":true,"movieFile":{}},
        {"title":null,"tmdbId":5,"hasFile":null,"movieFile":null}
    ]"#;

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

    async fn movies(url: &str, key: &str) -> Result<Vec<RadarrMovie>, CoreError> {
        within(Radarr::new().expect("client").movies(url, key)).await
    }

    fn movie(title: &str, tmdb_id: u32, has_file: bool, path: Option<&str>) -> RadarrMovie {
        RadarrMovie {
            title: title.to_owned(),
            tmdb_id: TmdbId::new(tmdb_id),
            has_file,
            path: path.map(str::to_owned),
        }
    }

    fn assert_clean(name: &str, result: &Result<Vec<RadarrMovie>, CoreError>, host_port: &str) {
        let error = result.as_ref().expect_err(name);
        let text = format!("{error} {error:?}");
        assert!(!text.contains(KEY), "{name}: {text}");
        assert!(!text.contains(host_port), "{name}: {text}");
    }

    #[tokio::test]
    async fn movies_carry_their_tmdb_id_and_file_path() {
        let stub = stub(vec![reply(200, FOUR_MOVIES)]).await;
        let found = movies(&stub.base_url, KEY).await.expect("movies");
        let expected = [
            movie("Zulu", 603, true, Some("/movies/Zulu/z.mkv")),
            movie("Mike", 550, false, None),
            movie("", 0, true, Some("/movies/x.mkv")),
            movie("Alpha", 0, false, None),
        ];
        assert_eq!(found, expected);
        let heads = stub.finish().await;
        let targets: Vec<_> = heads.iter().map(|head| target(head)).collect();
        assert_eq!(targets, ["/api/v3/movie"]);
    }

    #[tokio::test]
    async fn a_file_without_a_path_still_counts_as_a_file() {
        let stub = stub(vec![reply(200, FILE_SHAPES)]).await;
        let found = movies(&stub.base_url, KEY).await.expect("movies");
        let expected = [
            movie("A", 1, true, None),
            movie("B", 2, true, Some("/movies/b.mkv")),
            movie("C", 3, true, None),
            movie("D", 4, true, None),
            movie("", 5, false, None),
        ];
        assert_eq!(found, expected);
        stub.finish().await;
    }

    #[tokio::test]
    async fn api_key_goes_in_the_header_only() {
        let stub = stub(vec![reply(200, "[]")]).await;
        let url = format!("{}/radarr/", stub.base_url);
        movies(&url, KEY).await.expect("movies");
        let heads = stub.finish().await;
        for head in &heads {
            assert!(has_key(head), "{head}");
            let lowered = target(head).to_lowercase();
            assert!(!target(head).contains(KEY), "{head}");
            assert!(!lowered.contains("apikey"), "{head}");
        }
        let targets: Vec<_> = heads.iter().map(|head| target(head)).collect();
        assert_eq!(targets, ["/radarr/api/v3/movie"]);
    }

    #[tokio::test]
    async fn failures_name_no_secret() {
        let rows: [(&str, Vec<Reply>, bool); 6] = [
            ("401", vec![reply(401, "[]")], true),
            ("403", vec![reply(403, "[]")], true),
            ("500", vec![reply(500, "[]")], false),
            ("404", vec![reply(404, "[]")], false),
            ("not json", vec![reply(200, "not json")], false),
            (
                "object",
                vec![reply(200, r#"{"title":"Zulu","tmdbId":603}"#)],
                false,
            ),
        ];
        for (name, replies, refused) in rows {
            let stub = stub(replies).await;
            let result = movies(&stub.base_url, KEY).await;
            let host_port = host_port(&stub.base_url).to_owned();
            stub.abort();
            let as_expected = if refused {
                matches!(result, Err(CoreError::RadarrRefused))
            } else {
                matches!(result, Err(CoreError::Radarr))
            };
            assert!(as_expected, "{name}: {result:?}");
            assert_clean(name, &result, &host_port);
        }

        let other = stub(vec![reply(200, "[]")]).await;
        let location = format!("{}/api/v3/movie", other.base_url);
        let stub = stub(vec![(302, location)]).await;
        let result = movies(&stub.base_url, KEY).await;
        assert!(matches!(result, Err(CoreError::Radarr)), "redirect");
        assert_clean("redirect", &result, host_port(&stub.base_url));
        stub.abort();
        assert!(other.heads.lock().expect("lock").is_empty(), "redirect");
        other.abort();

        let closed = closed_url().await;
        let result = movies(&closed, KEY).await;
        assert!(matches!(result, Err(CoreError::Radarr)), "closed");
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
            let result = movies(url, key).await;
            assert!(
                matches!(result, Err(CoreError::InvalidRadarr)),
                "{url} {key:?}"
            );
            let text = format!("{result:?}");
            assert!(!text.contains(KEY), "{text}");
        }
        let https = format!("https://{}", host_port(&closed));
        let result = movies(&https, KEY).await;
        assert!(matches!(result, Err(CoreError::Radarr)), "https decoy");
    }

    #[tokio::test]
    async fn hung_radarr_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let hold = tokio::spawn(async move {
            let _held = listener.accept().await;
            tokio::time::sleep(STEP * 2).await;
        });
        let radarr = Radarr::with_timeout(Duration::from_millis(200)).expect("client");
        let result = within(radarr.movies(&base_url, KEY)).await;
        assert!(matches!(result, Err(CoreError::Radarr)));
        hold.abort();
    }
}
