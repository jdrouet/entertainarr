//! Prowlarr adapter for the core `Indexer` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::fmt;
use std::time::Duration;

use entertainarr_core::{
    DownloadLink, EpisodeQuery, Error as CoreError, Indexer, InfoHash, Release, Torrent,
    TorrentSource,
};
use reqwest::header::HeaderValue;
use serde::Deserialize;

const TIMEOUT: Duration = Duration::from_secs(60);
const TV_CATEGORY: &str = "5000";

/// The HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The API key cannot be sent as a header value. The key is not kept in the error.
    #[error("API key is not a valid header value")]
    ApiKey,
    #[error(transparent)]
    Client(#[from] reqwest::Error),
}

/// Searches releases through Prowlarr with its API key.
pub struct Prowlarr {
    client: reqwest::Client,
    base_url: String,
    key: HeaderValue,
}

impl fmt::Debug for Prowlarr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Prowlarr")
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Prowlarr {
    /// # Errors
    /// Returns an error if the API key is not a valid header value or the HTTP client cannot
    /// be built.
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, Error> {
        Self::with_timeout(base_url, api_key, TIMEOUT)
    }

    fn with_timeout(base_url: &str, api_key: &str, timeout: Duration) -> Result<Self, Error> {
        let mut key = HeaderValue::from_str(api_key).map_err(|_| Error::ApiKey)?;
        key.set_sensitive(true);
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            key,
        })
    }

    async fn query(&self, query: &str, kind: &str) -> Result<Vec<Release>, CoreError> {
        let response = self
            .client
            .get(format!("{}/api/v1/search", self.base_url))
            .header("x-api-key", self.key.clone())
            .query(&[
                ("query", query),
                ("type", kind),
                ("categories", TV_CATEGORY),
            ])
            .send()
            .await
            .map_err(|_| CoreError::Indexer)?;
        if !response.status().is_success() {
            return Err(CoreError::Indexer);
        }
        let results: Vec<SearchResult> = response.json().await.map_err(|_| CoreError::Indexer)?;
        Ok(results
            .into_iter()
            .filter_map(SearchResult::into_release)
            .collect())
    }
}

fn magnet_hash(link: &str) -> Option<InfoHash> {
    link.strip_prefix("magnet:?")?
        .split('&')
        .find_map(|part| part.strip_prefix("xt=urn:btih:"))
        .and_then(InfoHash::parse)
}

impl Indexer for Prowlarr {
    async fn search(&self, query: &EpisodeQuery<'_>) -> Result<Vec<Release>, CoreError> {
        let (season, number) = (query.season.get(), query.number.get());
        let by_id = format!(
            "{{TmdbId:{}}}{{Season:{season}}}{{Episode:{number}}}",
            query.show.get()
        );
        // The id query is best effort: not every indexer supports it.
        let mut found = self.query(&by_id, "tvsearch").await.unwrap_or_default();
        let by_title = format!("{} S{season:02}E{number:02}", query.title);
        found.extend(self.query(&by_title, "search").await?);
        Ok(found)
    }

    fn torrent(
        &self,
        link: &DownloadLink,
    ) -> impl Future<Output = Result<Torrent, CoreError>> + Send {
        std::future::ready(
            magnet_hash(link.as_str())
                .ok_or(CoreError::Indexer)
                .map(|hash| Torrent {
                    hash,
                    source: TorrentSource::Magnet(link.clone()),
                }),
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResult {
    title: String,
    size: u64,
    seeders: Option<u32>,
    protocol: String,
    magnet_url: Option<String>,
    download_url: Option<String>,
}

impl SearchResult {
    /// Torrents only. A magnet link needs a 40-hex hash, else the download URL is used.
    fn into_release(self) -> Option<Release> {
        if self.protocol != "torrent" {
            return None;
        }
        let link = self
            .magnet_url
            .filter(|magnet| magnet_hash(magnet).is_some())
            .or(self.download_url)?;
        Some(Release {
            title: self.title,
            size: self.size,
            seeders: self.seeders.unwrap_or(0),
            link: DownloadLink::new(link),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::{Arc, Mutex};

    use entertainarr_core::{EpisodeNumber, SeasonNumber, TmdbId};
    use reqwest::Url;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::*;

    const KEY: &str = "test-key-not-a-real-one";
    const STEP: Duration = Duration::from_secs(5);
    const HEX: &str = "0123456789abcdef0123456789abcdef01234567";
    const BY_ID: &str = r#"[{"title":"by id","size":1,"seeders":3,"protocol":"torrent","downloadUrl":"http://p/a"}]"#;
    const BY_TITLE: &str = r#"[{"title":"by title","size":2,"seeders":4,"protocol":"torrent","downloadUrl":"http://p/b"}]"#;

    type Reply = (u16, &'static str);

    struct Stub {
        base_url: String,
        heads: Arc<Mutex<Vec<String>>>,
        task: JoinHandle<()>,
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
            let location = if status == 302 {
                format!("Location: {body}\r\n")
            } else {
                String::new()
            };
            let body = if status == 302 { "" } else { body };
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
        fn prowlarr(&self) -> Prowlarr {
            Prowlarr::new(&self.base_url, KEY).expect("client")
        }

        async fn finish(self) -> Vec<String> {
            within(self.task).await.expect("stub task");
            self.heads.lock().expect("lock").clone()
        }
    }

    async fn closed_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    }

    fn target(head: &str) -> &str {
        head.lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .expect("request target")
    }

    fn url(head: &str) -> Url {
        Url::parse(&format!("http://stub{}", target(head))).expect("url")
    }

    fn param(url: &Url, name: &str) -> String {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .expect("param")
    }

    fn has_key(head: &str) -> bool {
        head.lines().skip(1).any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("x-api-key") && value.trim() == KEY
            })
        })
    }

    async fn search(prowlarr: &Prowlarr) -> Result<Vec<Release>, CoreError> {
        let query = EpisodeQuery {
            show: TmdbId::new(7).expect("id"),
            title: "Breaking Bad",
            season: SeasonNumber::new(1),
            number: EpisodeNumber::new(2),
        };
        within(prowlarr.search(&query)).await
    }

    fn titles(releases: &[Release]) -> Vec<&str> {
        releases.iter().map(|r| r.title.as_str()).collect()
    }

    #[tokio::test]
    async fn search_asks_by_tmdb_id_then_by_title() {
        let stub = stub(vec![(200, BY_ID), (200, BY_TITLE)]).await;
        let found = search(&stub.prowlarr()).await.expect("search");
        assert_eq!(titles(&found), ["by id", "by title"]);
        let heads = stub.finish().await;
        let expected = [
            ("{TmdbId:7}{Season:1}{Episode:2}", "tvsearch"),
            ("Breaking Bad S01E02", "search"),
        ];
        assert_eq!(heads.len(), 2);
        for (head, (query, kind)) in heads.iter().zip(expected) {
            let url = url(head);
            assert_eq!(url.path(), "/api/v1/search");
            assert_eq!(param(&url, "query"), query);
            assert_eq!(param(&url, "type"), kind);
            assert_eq!(param(&url, "categories"), "5000");
            assert!(has_key(head), "{head}");
        }
    }

    #[tokio::test]
    async fn id_query_failure_falls_back_to_title_results() {
        for (status, body) in [(500, BY_ID), (200, "not json"), (401, "[]")] {
            let stub = stub(vec![(status, body), (200, BY_TITLE)]).await;
            let found = search(&stub.prowlarr()).await.expect("search");
            assert_eq!(titles(&found), ["by title"], "{status} {body}");
            stub.finish().await;
        }
    }

    #[tokio::test]
    async fn failures_are_indexer_errors() {
        for (status, body) in [(500, "[]"), (200, "not json"), (401, "[]")] {
            let stub = stub(vec![(200, "[]"), (status, body)]).await;
            let result = search(&stub.prowlarr()).await;
            assert!(matches!(result, Err(CoreError::Indexer)), "{status} {body}");
            stub.finish().await;
        }
        let prowlarr = Prowlarr::new(&closed_url().await, KEY).expect("client");
        assert!(matches!(search(&prowlarr).await, Err(CoreError::Indexer)));
    }

    #[tokio::test]
    async fn search_keeps_torrents_with_a_link() {
        let body = format!(
            r#"[
            {{"title":"usenet","size":1,"seeders":1,"protocol":"usenet","downloadUrl":"http://p/n"}},
            {{"title":"no link","size":1,"seeders":1,"protocol":"torrent"}},
            {{"title":"hash only","size":1,"seeders":1,"protocol":"torrent","infoHash":"{HEX}"}},
            {{"title":"null seeders","size":5,"seeders":null,"protocol":"torrent","downloadUrl":"http://p/d"}},
            {{"title":"absent seeders","size":6,"protocol":"torrent","downloadUrl":"http://p/e"}}
        ]"#
        );
        let body: &'static str = Box::leak(body.into_boxed_str());
        let stub = stub(vec![(200, body), (200, "[]")]).await;
        let found = search(&stub.prowlarr()).await.expect("search");
        let seen: Vec<_> = found
            .iter()
            .map(|r| (r.title.as_str(), r.size, r.seeders, r.link.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                ("null seeders", 5, 0, "http://p/d"),
                ("absent seeders", 6, 0, "http://p/e")
            ]
        );
        stub.finish().await;
    }

    #[tokio::test]
    async fn magnet_without_hex_hash_uses_the_download_url() {
        let base32 = "magnet:?xt=urn:btih:ABCDEFGHIJKLMNOPQRSTUVWXYZ234567&dn=x";
        let hex = format!("magnet:?dn=x&xt=urn:btih:{HEX}");
        let body = format!(
            r#"[
            {{"title":"base32","size":1,"seeders":1,"protocol":"torrent","magnetUrl":"{base32}","downloadUrl":"http://p/f"}},
            {{"title":"hex","size":1,"seeders":1,"protocol":"torrent","magnetUrl":"{hex}","downloadUrl":"http://p/g"}}
        ]"#
        );
        let body: &'static str = Box::leak(body.into_boxed_str());
        let stub = stub(vec![(200, body), (200, "[]")]).await;
        let found = search(&stub.prowlarr()).await.expect("search");
        let links: Vec<_> = found.iter().map(|r| r.link.as_str()).collect();
        assert_eq!(links, ["http://p/f", hex.as_str()]);
        stub.finish().await;
    }

    #[tokio::test]
    async fn magnet_torrent_needs_no_request() {
        let prowlarr = Prowlarr::new(&closed_url().await, KEY).expect("client");
        let link = DownloadLink::new(format!("magnet:?xt=urn:btih:{}&dn=x", HEX.to_uppercase()));
        let torrent = within(prowlarr.torrent(&link)).await.expect("torrent");
        assert_eq!(torrent.hash.as_str(), HEX);
        assert_eq!(torrent.source, TorrentSource::Magnet(link));
        for other in ["http://p/file.torrent", "magnet:?xt=urn:btih:ABCDEFGH"] {
            let result = within(prowlarr.torrent(&DownloadLink::new(other))).await;
            assert!(matches!(result, Err(CoreError::Indexer)), "{other}");
        }
    }

    #[tokio::test]
    async fn api_key_is_sent_only_as_a_header() {
        let stub = stub(vec![(200, "[]"), (200, "[]")]).await;
        search(&stub.prowlarr()).await.expect("search");
        for head in stub.finish().await {
            assert!(!target(&head).contains(KEY), "{head}");
        }
    }

    #[test]
    fn debug_output_hides_the_key() {
        let prowlarr = Prowlarr::new("http://127.0.0.1:1", KEY).expect("client");
        assert!(!format!("{prowlarr:?}").contains(KEY));
        let error = Prowlarr::new("http://127.0.0.1:1", "secret\nkey").expect_err("invalid key");
        for text in [format!("{error}"), format!("{error:?}")] {
            assert!(!text.contains("secret"), "{text}");
        }
    }

    #[tokio::test]
    async fn redirect_never_carries_the_key() {
        let other = stub(vec![(200, "[]"), (200, "[]")]).await;
        let elsewhere: &'static str =
            Box::leak(format!("{}/elsewhere", other.base_url).into_boxed_str());
        let stub = stub(vec![(302, elsewhere), (302, elsewhere)]).await;
        let result = search(&stub.prowlarr()).await;
        assert!(matches!(result, Err(CoreError::Indexer)));
        stub.finish().await;
        assert!(other.heads.lock().expect("lock").is_empty());
        other.task.abort();
    }

    #[tokio::test]
    async fn hung_prowlarr_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let hold = tokio::spawn(async move {
            let _held = listener.accept().await;
            tokio::time::sleep(STEP).await;
        });
        let prowlarr =
            Prowlarr::with_timeout(&base_url, KEY, Duration::from_millis(200)).expect("client");
        assert!(matches!(search(&prowlarr).await, Err(CoreError::Indexer)));
        hold.abort();
    }
}
