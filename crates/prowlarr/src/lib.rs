//! Prowlarr adapter for the core `Indexer` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

mod bencode;

use std::fmt;
use std::future::{Future, poll_fn};
use std::task::Poll;
use std::time::Duration;

use entertainarr_core::{
    AlbumQuery, DownloadLink, EpisodeQuery, Error as CoreError, Indexer, InfoHash, MovieQuery,
    Release, Torrent, TorrentSource,
};
use reqwest::Url;
use reqwest::header::{HeaderValue, LOCATION};
use serde::Deserialize;
use serde::de::DeserializeOwned;

const TORRENT_TIMEOUT: Duration = Duration::from_secs(60);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);
const TV_CATEGORY: &str = "5000";
const MOVIE_CATEGORY: &str = "2000";
const AUDIO_CATEGORY: &str = "3000";
const MAX_REDIRECTS: usize = 5;
const MAX_TORRENT_BYTES: usize = 4 * 1024 * 1024;

/// The HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The API key cannot be sent as a header value. The key is not kept in the error.
    #[error("API key is not a valid header value")]
    ApiKey,
    #[error("base URL must be http(s) with a host")]
    InvalidUrl,
    #[error(transparent)]
    Client(#[from] reqwest::Error),
}

/// Searches releases through Prowlarr with its API key.
pub struct Prowlarr {
    client: reqwest::Client,
    base_url: String,
    key: HeaderValue,
    search_timeout: Duration,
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
    /// Returns an error if the base URL is not http(s) with a host, the API key is not a valid
    /// header value, or the HTTP client cannot be built.
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, Error> {
        Self::with_timeout(base_url, api_key, SEARCH_TIMEOUT)
    }

    fn with_timeout(base_url: &str, api_key: &str, timeout: Duration) -> Result<Self, Error> {
        let url = Url::parse(base_url).map_err(|_| Error::InvalidUrl)?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(Error::InvalidUrl);
        }
        let mut key = HeaderValue::from_str(api_key).map_err(|_| Error::ApiKey)?;
        key.set_sensitive(true);
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(TORRENT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            key,
            search_timeout: timeout,
        })
    }

    async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<T, CoreError> {
        let response = self
            .client
            .get(format!("{}{path}", self.base_url))
            .header("x-api-key", self.key.clone())
            .query(params)
            .timeout(self.search_timeout)
            .send()
            .await
            .map_err(|_| CoreError::Indexer)?;
        if !response.status().is_success() {
            return Err(CoreError::Indexer);
        }
        response.json().await.map_err(|_| CoreError::Indexer)
    }

    async fn enabled_indexers(&self) -> Result<Vec<ListedIndexer>, CoreError> {
        let mut indexers: Vec<ListedIndexer> = self.get("/api/v1/indexer", &[]).await?;
        indexers.retain(|indexer| indexer.enable);
        Ok(indexers)
    }

    async fn query(
        &self,
        indexer: &ListedIndexer,
        query: &str,
        kind: &str,
        category: &str,
    ) -> Result<Vec<Release>, CoreError> {
        let id = indexer.id.to_string();
        let params = [
            ("query", query),
            ("type", kind),
            ("categories", category),
            ("indexerIds", id.as_str()),
        ];
        let results: Vec<SearchResult> = self.get("/api/v1/search", &params).await?;
        Ok(results
            .into_iter()
            .filter_map(SearchResult::into_release)
            .collect())
    }

    /// Asks every enabled indexer every `(query, type)` pair at once. Only the last pair, the
    /// text query, decides whether an indexer answered; the others are best effort.
    async fn search_all(
        &self,
        queries: &[(&str, &str)],
        category: &str,
    ) -> Result<Vec<Release>, CoreError> {
        let indexers = self.enabled_indexers().await?;
        if indexers.is_empty() {
            return Ok(Vec::new());
        }
        let mut requests = Vec::new();
        for &(query, kind) in queries {
            for indexer in &indexers {
                requests.push(self.query(indexer, query, kind, category));
            }
        }
        let answers = join_all(requests).await;
        if answers
            .iter()
            .rev()
            .take(indexers.len())
            .all(Result::is_err)
        {
            return Err(CoreError::Indexer);
        }
        Ok(answers.into_iter().flatten().flatten().collect())
    }

    /// Follows redirects by hand so the API key only goes to Prowlarr itself.
    async fn fetch(&self, link: &str) -> Result<Torrent, CoreError> {
        let base = Url::parse(&self.base_url).map_err(|_| CoreError::Indexer)?;
        let mut url = Url::parse(link).map_err(|_| CoreError::Indexer)?;
        for _ in 0..=MAX_REDIRECTS {
            if !matches!(url.scheme(), "http" | "https") {
                return Err(CoreError::Indexer);
            }
            let mut request = self.client.get(url.clone());
            if same_origin(&url, &base) {
                request = request.header("x-api-key", self.key.clone());
            }
            let response = request.send().await.map_err(|_| CoreError::Indexer)?;
            let status = response.status();
            if status.is_redirection() {
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(CoreError::Indexer)?;
                if location.starts_with("magnet:") {
                    return magnet_torrent(&DownloadLink::new(location));
                }
                url = url.join(location).map_err(|_| CoreError::Indexer)?;
            } else if status.is_success() {
                return read_torrent(response).await;
            } else {
                return Err(CoreError::Indexer);
            }
        }
        Err(CoreError::Indexer)
    }
}

/// Runs the futures at the same time. Outputs keep the order of the futures.
async fn join_all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut slots: Vec<_> = futures.into_iter().map(|f| (Box::pin(f), None)).collect();
    poll_fn(|cx| {
        let mut done = Poll::Ready(());
        for (future, output) in &mut slots {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => done = Poll::Pending,
                }
            }
        }
        done
    })
    .await;
    slots.into_iter().filter_map(|(_, output)| output).collect()
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

async fn read_torrent(mut response: reqwest::Response) -> Result<Torrent, CoreError> {
    let too_big = |len: usize| len > MAX_TORRENT_BYTES;
    if response
        .content_length()
        .is_some_and(|len| usize::try_from(len).map_or(true, too_big))
    {
        return Err(CoreError::Indexer);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| CoreError::Indexer)? {
        if too_big(body.len() + chunk.len()) {
            return Err(CoreError::Indexer);
        }
        body.extend_from_slice(&chunk);
    }
    let hash = bencode::info_hash(&body).ok_or(CoreError::Indexer)?;
    Ok(Torrent {
        hash,
        source: TorrentSource::File(body),
    })
}

fn magnet_torrent(link: &DownloadLink) -> Result<Torrent, CoreError> {
    let hash = magnet_hash(link.as_str()).ok_or(CoreError::Indexer)?;
    Ok(Torrent {
        hash,
        source: TorrentSource::Magnet(link.clone()),
    })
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
        let by_title = if query.by_number {
            format!("{} {number:02}", query.title)
        } else {
            format!("{} S{season:02}E{number:02}", query.title)
        };
        let queries = [(by_id.as_str(), "tvsearch"), (by_title.as_str(), "search")];
        self.search_all(&queries, TV_CATEGORY).await
    }

    async fn search_movie(&self, query: &MovieQuery<'_>) -> Result<Vec<Release>, CoreError> {
        let by_id = format!("{{TmdbId:{}}}", query.movie.get());
        let by_title = format!("{} {}", query.title, query.year);
        let queries = [(by_id.as_str(), "movie"), (by_title.as_str(), "search")];
        self.search_all(&queries, MOVIE_CATEGORY).await
    }

    async fn search_album(&self, query: &AlbumQuery<'_>) -> Result<Vec<Release>, CoreError> {
        let text = format!("{} {}", query.artist, query.title);
        self.search_all(&[(&text, "search")], AUDIO_CATEGORY).await
    }

    async fn torrent(&self, link: &DownloadLink) -> Result<Torrent, CoreError> {
        if link.as_str().starts_with("magnet:") {
            magnet_torrent(link)
        } else {
            self.fetch(link.as_str()).await
        }
    }
}

/// Other fields can hold secrets, so they are never read.
#[derive(Deserialize)]
struct ListedIndexer {
    id: i64,
    enable: bool,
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use entertainarr_core::{EpisodeNumber, MusicBrainzId, SeasonNumber, TmdbId};
    use reqwest::Url;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::{JoinHandle, JoinSet};
    use tokio::time::timeout;

    use super::*;

    const KEY: &str = "test-key-not-a-real-one";
    const STEP: Duration = Duration::from_secs(5);
    const HEX: &str = "0123456789abcdef0123456789abcdef01234567";
    const BY_ID: &str = r#"[{"title":"by id","size":1,"seeders":3,"protocol":"torrent","downloadUrl":"http://p/a"}]"#;
    const BY_TITLE: &str = r#"[{"title":"by title","size":2,"seeders":4,"protocol":"torrent","downloadUrl":"http://p/b"}]"#;

    const ONE: &str = r#"[{"id":1,"enable":true}]"#;
    const NINE_AND_TWO: &str = r#"[{"id":9,"enable":true},{"id":2,"enable":true}]"#;

    #[derive(Clone, Copy)]
    enum Hold {
        For(Duration),
        /// Until this many search requests have arrived.
        Until(usize),
    }

    #[derive(Clone, Copy)]
    struct Reply {
        status: u16,
        body: &'static str,
        hold: Hold,
    }

    fn now(status: u16, body: &'static str) -> Reply {
        let hold = Hold::For(Duration::ZERO);
        Reply { status, body, hold }
    }

    /// Headers and then a body that never comes.
    fn hang() -> Reply {
        Reply {
            hold: Hold::Until(usize::MAX),
            ..now(200, "[]")
        }
    }

    fn release(title: &str) -> &'static str {
        let body = format!(
            r#"[{{"title":"{title}","size":1,"seeders":1,"protocol":"torrent","downloadUrl":"http://p/a"}}]"#
        );
        Box::leak(body.into_boxed_str())
    }

    type Answer = Arc<dyn Fn(&Url) -> Reply + Send + Sync>;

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

    fn searches_in(heads: &Mutex<Vec<String>>) -> Vec<Url> {
        let heads = heads.lock().expect("lock");
        let urls = heads.iter().map(|head| url(head));
        urls.filter(|url| url.path() == "/api/v1/search").collect()
    }

    /// Sends the headers before the hold, so a held reply is a body that is slow to come.
    async fn respond(mut stream: TcpStream, answer: Answer, heads: Arc<Mutex<Vec<String>>>) {
        let head = read_head(&mut stream).await;
        let Reply { status, body, hold } = answer(&url(&head));
        heads.lock().expect("lock").push(head);
        let (location, body) = if status == 302 {
            (format!("Location: {body}\r\n"), "")
        } else {
            (String::new(), body)
        };
        let headers = format!(
            "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{location}\r\n",
            body.len()
        );
        // The client may have given up, so write errors are ignored.
        let _ = stream.write_all(headers.as_bytes()).await;
        match hold {
            Hold::For(time) => tokio::time::sleep(time).await,
            Hold::Until(count) => {
                while searches_in(&heads).len() < count {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
        let _ = stream.write_all(body.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    async fn stub(answer: impl Fn(&Url) -> Reply + Send + Sync + 'static) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let heads = Arc::new(Mutex::new(Vec::new()));
        let (answer, seen): (Answer, _) = (Arc::new(answer), Arc::clone(&heads));
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.expect("accept");
                connections.spawn(respond(stream, Arc::clone(&answer), Arc::clone(&seen)));
            }
        });
        Stub {
            base_url,
            heads,
            task,
        }
    }

    /// A Prowlarr with this indexer list; `answer` gets the indexer ID and the search type.
    async fn indexers(
        list: &'static str,
        answer: impl Fn(&str, &str) -> Reply + Send + Sync + 'static,
    ) -> Stub {
        stub(move |url| {
            if url.path() == "/api/v1/indexer" {
                return now(200, list);
            }
            let ids: Vec<_> = url
                .query_pairs()
                .filter(|(key, _)| key == "indexerIds")
                .collect();
            match ids.as_slice() {
                [(_, id)] => answer(id, &param(url, "type")),
                _ => now(400, "[]"),
            }
        })
        .await
    }

    async fn answering(by_id: (u16, &'static str), by_text: (u16, &'static str)) -> Stub {
        indexers(ONE, move |_, kind| {
            let (status, body) = if kind == "search" { by_text } else { by_id };
            now(status, body)
        })
        .await
    }

    impl Drop for Stub {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl Stub {
        fn prowlarr(&self) -> Prowlarr {
            Prowlarr::new(&self.base_url, KEY).expect("client")
        }

        fn limited(&self, limit: Duration) -> Prowlarr {
            Prowlarr::with_timeout(&self.base_url, KEY, limit).expect("client")
        }

        fn heads(&self) -> Vec<String> {
            self.heads.lock().expect("lock").clone()
        }

        /// The search requests, by indexer, the id query before the text query.
        fn searches(&self) -> Vec<Url> {
            let mut urls = searches_in(&self.heads);
            urls.sort_by_key(|url| (param(url, "indexerIds"), param(url, "type") == "search"));
            urls
        }
    }

    /// Writes each raw reply and keeps the connection open, so a body that never comes can hang.
    async fn serve_raw(
        listener: TcpListener,
        replies: Vec<Vec<u8>>,
        heads: Arc<Mutex<Vec<String>>>,
    ) {
        let mut open = Vec::new();
        for reply in replies {
            let (mut stream, _) = within(listener.accept()).await.expect("accept");
            let head = read_head(&mut stream).await;
            heads.lock().expect("lock").push(head);
            let _ = stream.write_all(&reply).await;
            open.push(stream);
        }
        std::future::pending::<()>().await;
    }

    async fn raw_stub(replies: Vec<Vec<u8>>) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let heads = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn(serve_raw(listener, replies, Arc::clone(&heads)));
        Stub {
            base_url,
            heads,
            task,
        }
    }

    fn response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n");
        [head.as_bytes(), body].concat()
    }

    fn file_reply(body: &[u8]) -> Vec<u8> {
        response(
            "200 OK",
            &format!("Content-Length: {}\r\n", body.len()),
            body,
        )
    }

    fn redirect(location: &str) -> Vec<u8> {
        response(
            "302 Found",
            &format!("Location: {location}\r\nContent-Length: 0\r\n"),
            b"",
        )
    }

    fn torrent_of_size(total: usize) -> Vec<u8> {
        let (head, tail) = (b"d8:announce".as_slice(), b"4:infod6:lengthi1e4:name1:aee");
        let pad = total - head.len() - tail.len() - 8;
        let data = [head, format!("{pad}:").as_bytes(), &b"a".repeat(pad), tail].concat();
        assert_eq!(data.len(), total);
        data
    }

    async fn fetch(prowlarr: &Prowlarr, link: &str) -> Result<Torrent, CoreError> {
        within(prowlarr.torrent(&DownloadLink::new(link))).await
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

    #[test]
    fn origin_is_scheme_host_and_effective_port() {
        for (a, b, same) in [
            ("HTTP://Host:80/x", "http://host", true),
            ("https://h:9696", "http://h:9696", false),
            ("http://a:9696", "http://b:9696", false),
            ("http://h", "http://h:8080", false),
        ] {
            let (a, b) = (Url::parse(a).expect("a"), Url::parse(b).expect("b"));
            assert_eq!(same_origin(&a, &b), same, "{a} {b}");
        }
    }

    async fn search(prowlarr: &Prowlarr) -> Result<Vec<Release>, CoreError> {
        let query = EpisodeQuery {
            show: TmdbId::new(7).expect("id"),
            title: "Breaking Bad",
            season: SeasonNumber::new(1),
            number: EpisodeNumber::new(2),
            by_number: false,
        };
        within(prowlarr.search(&query)).await
    }

    fn titles(releases: &[Release]) -> Vec<&str> {
        releases.iter().map(|r| r.title.as_str()).collect()
    }

    #[tokio::test]
    async fn show_whose_numbers_run_on_is_searched_by_title_and_number() {
        for (season, number, id, text) in [
            (
                23,
                1180,
                "{TmdbId:7}{Season:23}{Episode:1180}",
                "Breaking Bad 1180",
            ),
            (1, 5, "{TmdbId:7}{Season:1}{Episode:5}", "Breaking Bad 05"),
        ] {
            let stub = answering((200, BY_ID), (200, BY_TITLE)).await;
            let query = EpisodeQuery {
                show: TmdbId::new(7).expect("id"),
                title: "Breaking Bad",
                season: SeasonNumber::new(season),
                number: EpisodeNumber::new(number),
                by_number: true,
            };
            within(stub.prowlarr().search(&query))
                .await
                .expect("search");
            let searches = stub.searches();
            let sent: Vec<_> = searches.iter().map(|url| param(url, "query")).collect();
            assert_eq!(sent, [id, text], "{text}");
        }
    }

    #[tokio::test]
    async fn search_asks_by_tmdb_id_and_by_title() {
        let stub = answering((200, BY_ID), (200, BY_TITLE)).await;
        let found = search(&stub.prowlarr()).await.expect("search");
        assert_eq!(titles(&found), ["by id", "by title"]);
        let expected = [
            ("{TmdbId:7}{Season:1}{Episode:2}", "tvsearch"),
            ("Breaking Bad S01E02", "search"),
        ];
        let searches = stub.searches();
        assert_eq!(searches.len(), 2);
        for (url, (query, kind)) in searches.iter().zip(expected) {
            assert_eq!(param(url, "query"), query);
            assert_eq!(param(url, "type"), kind);
            assert_eq!(param(url, "categories"), "5000");
        }
        assert!(stub.heads().iter().all(|head| has_key(head)));
    }

    async fn search_movie(prowlarr: &Prowlarr) -> Result<Vec<Release>, CoreError> {
        let query = MovieQuery {
            movie: TmdbId::new(11).expect("id"),
            title: "Stub Movie",
            year: 2021,
        };
        within(prowlarr.search_movie(&query)).await
    }

    #[tokio::test]
    async fn movie_search_queries_by_id_and_title_in_movie_category() {
        let stub = answering((200, BY_ID), (200, BY_TITLE)).await;
        let found = search_movie(&stub.prowlarr()).await.expect("search");
        assert_eq!(titles(&found), ["by id", "by title"]);
        let expected = [("{TmdbId:11}", "movie"), ("Stub Movie 2021", "search")];
        let searches = stub.searches();
        assert_eq!(searches.len(), 2);
        for (url, (query, kind)) in searches.iter().zip(expected) {
            assert_eq!(param(url, "query"), query);
            assert_eq!(param(url, "type"), kind);
            assert_eq!(param(url, "categories"), "2000");
        }
    }

    #[tokio::test]
    async fn movie_search_by_id_is_best_effort() {
        let stub = answering((500, BY_ID), (200, BY_TITLE)).await;
        let found = search_movie(&stub.prowlarr()).await.expect("search");
        assert_eq!(titles(&found), ["by title"]);
        assert_eq!(stub.heads().len(), 3);
    }

    #[tokio::test]
    async fn failed_movie_title_search_is_indexer_error() {
        let stub = answering((200, "[]"), (500, "[]")).await;
        let result = search_movie(&stub.prowlarr()).await;
        assert!(matches!(result, Err(CoreError::Indexer)));
        assert_eq!(stub.heads().len(), 3);
    }

    async fn search_album(prowlarr: &Prowlarr) -> Result<Vec<Release>, CoreError> {
        let id = MusicBrainzId::parse("00000000-0000-4000-8000-000000000001").expect("id");
        let query = AlbumQuery {
            album: &id,
            artist: "Stub Artist",
            title: "Stub Album",
        };
        within(prowlarr.search_album(&query)).await
    }

    #[tokio::test]
    async fn album_search_asks_once_by_artist_and_title_in_the_audio_category() {
        let two = r#"[
            {"title":"first","size":1,"seeders":3,"protocol":"torrent","downloadUrl":"http://p/a"},
            {"title":"second","size":2,"seeders":4,"protocol":"torrent","downloadUrl":"http://p/b"}
        ]"#;
        let stub = answering((200, "[]"), (200, two)).await;
        let found = search_album(&stub.prowlarr()).await.expect("search");
        assert_eq!(titles(&found), ["first", "second"]);
        let searches = stub.searches();
        assert_eq!(searches.len(), 1);
        assert_eq!(param(&searches[0], "query"), "Stub Artist Stub Album");
        assert_eq!(param(&searches[0], "type"), "search");
        assert_eq!(param(&searches[0], "categories"), "3000");
        assert!(stub.heads().iter().all(|head| has_key(head)));
    }

    #[tokio::test]
    async fn failed_album_search_is_indexer_error() {
        for (status, body) in [(500, "[]"), (200, "not json")] {
            let stub = answering((200, "[]"), (status, body)).await;
            let result = search_album(&stub.prowlarr()).await;
            assert!(matches!(result, Err(CoreError::Indexer)), "{status} {body}");
            assert_eq!(stub.heads().len(), 2, "{status} {body}");
        }
        let prowlarr = Prowlarr::new(&closed_url().await, KEY).expect("client");
        assert!(matches!(
            search_album(&prowlarr).await,
            Err(CoreError::Indexer)
        ));
    }

    #[tokio::test]
    async fn id_query_failure_falls_back_to_title_results() {
        for (status, body) in [(500, BY_ID), (200, "not json"), (401, "[]")] {
            let stub = answering((status, body), (200, BY_TITLE)).await;
            let found = search(&stub.prowlarr()).await.expect("search");
            assert_eq!(titles(&found), ["by title"], "{status} {body}");
            assert_eq!(stub.heads().len(), 3, "{status} {body}");
        }
    }

    #[tokio::test]
    async fn failures_are_indexer_errors() {
        for (status, body) in [(500, "[]"), (200, "not json"), (401, "[]")] {
            let stub = answering((200, "[]"), (status, body)).await;
            let result = search(&stub.prowlarr()).await;
            assert!(matches!(result, Err(CoreError::Indexer)), "{status} {body}");
            assert_eq!(stub.heads().len(), 3, "{status} {body}");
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
        let stub = answering((200, body), (200, "[]")).await;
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
        assert_eq!(stub.heads().len(), 3);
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
        let stub = answering((200, body), (200, "[]")).await;
        let found = search(&stub.prowlarr()).await.expect("search");
        let links: Vec<_> = found.iter().map(|r| r.link.as_str()).collect();
        assert_eq!(links, ["http://p/f", hex.as_str()]);
        assert_eq!(stub.heads().len(), 3);
    }

    #[tokio::test]
    async fn magnet_torrent_needs_no_request() {
        let prowlarr = Prowlarr::new(&closed_url().await, KEY).expect("client");
        let link = DownloadLink::new(format!("magnet:?xt=urn:btih:{}&dn=x", HEX.to_uppercase()));
        let torrent = within(prowlarr.torrent(&link)).await.expect("torrent");
        assert_eq!(torrent.hash.as_str(), HEX);
        assert_eq!(torrent.source, TorrentSource::Magnet(link));
        let other = DownloadLink::new("magnet:?xt=urn:btih:ABCDEFGH");
        let result = within(prowlarr.torrent(&other)).await;
        assert!(matches!(result, Err(CoreError::Indexer)));
    }

    #[tokio::test]
    async fn api_key_is_sent_only_as_a_header() {
        let stub = answering((200, "[]"), (200, "[]")).await;
        search(&stub.prowlarr()).await.expect("search");
        let heads = stub.heads();
        assert_eq!(heads.len(), 3);
        for head in heads {
            assert!(has_key(&head), "{head}");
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

    #[test]
    fn base_url_must_be_http_with_a_host() {
        for url in ["not-a-url", "ftp://host/", "mailto:foo", "file:///x"] {
            let result = Prowlarr::new(url, KEY);
            assert!(matches!(result, Err(Error::InvalidUrl)), "{url}");
        }
        assert!(Prowlarr::new("https://host:9696/prowlarr", KEY).is_ok());
    }

    #[tokio::test]
    async fn redirect_never_carries_the_key() {
        let other = stub(|_| now(200, "[]")).await;
        let elsewhere: &'static str =
            Box::leak(format!("{}/elsewhere", other.base_url).into_boxed_str());
        for list_redirects in [true, false] {
            let stub = stub(move |url| {
                if list_redirects || url.path() != "/api/v1/indexer" {
                    now(302, elsewhere)
                } else {
                    now(200, ONE)
                }
            })
            .await;
            let result = search(&stub.prowlarr()).await;
            assert!(matches!(result, Err(CoreError::Indexer)));
            let requests = if list_redirects { 1 } else { 3 };
            assert_eq!(stub.heads().len(), requests);
        }
        assert_eq!(other.heads().len(), 0);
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

    #[tokio::test]
    async fn torrent_file_is_fetched_and_hashed() {
        let body: &[u8] = b"d8:announce10:http://t/a4:infod6:lengthi1e4:name1:aee";
        let stub = raw_stub(vec![file_reply(body)]).await;
        let link = format!("{}/dl/a.torrent", stub.base_url);
        let torrent = fetch(&stub.prowlarr(), &link).await.expect("torrent");
        assert_eq!(
            torrent.hash.as_str(),
            "8aa9d3c65b0164d222d9b2527a70f125668575ef"
        );
        assert_eq!(torrent.source, TorrentSource::File(body.to_vec()));
        let heads = stub.heads.lock().expect("lock").clone();
        assert!(
            target(&heads[0]) == "/dl/a.torrent" && has_key(&heads[0]),
            "{heads:?}"
        );
        stub.task.abort();
    }

    #[tokio::test]
    async fn malformed_torrents_are_indexer_errors() {
        for body in [&b"d8:announce1:x4:infoi1ee"[..], b"not bencode", b""] {
            let stub = raw_stub(vec![file_reply(body)]).await;
            let result = fetch(&stub.prowlarr(), &format!("{}/f", stub.base_url)).await;
            assert!(matches!(result, Err(CoreError::Indexer)), "{body:?}");
            stub.task.abort();
        }
    }

    #[tokio::test]
    async fn oversized_torrent_is_refused() {
        const CAP: usize = 4 * 1024 * 1024;
        let declared = response("200 OK", &format!("Content-Length: {}\r\n", CAP + 1), b"");
        let streamed = response("200 OK", "", &torrent_of_size(CAP + 1));
        for (name, reply) in [("declared", declared), ("streamed", streamed)] {
            let stub = raw_stub(vec![reply]).await;
            let result = fetch(&stub.prowlarr(), &format!("{}/f", stub.base_url)).await;
            assert!(matches!(result, Err(CoreError::Indexer)), "{name}");
            stub.task.abort();
        }
        let stub = raw_stub(vec![file_reply(&torrent_of_size(CAP))]).await;
        let torrent = fetch(&stub.prowlarr(), &format!("{}/f", stub.base_url)).await;
        assert!(
            matches!(torrent, Ok(t) if matches!(&t.source, TorrentSource::File(b) if b.len() == CAP))
        );
        stub.task.abort();
    }

    #[tokio::test]
    async fn redirect_to_a_magnet_becomes_a_magnet_torrent() {
        let magnet = format!("magnet:?xt=urn:btih:{HEX}&dn=x");
        let stub = raw_stub(vec![redirect(&magnet)]).await;
        let torrent = fetch(&stub.prowlarr(), &format!("{}/f", stub.base_url)).await;
        let torrent = torrent.expect("torrent");
        assert_eq!(torrent.hash.as_str(), HEX);
        assert_eq!(
            torrent.source,
            TorrentSource::Magnet(DownloadLink::new(magnet))
        );
        stub.task.abort();
        let stub = raw_stub(vec![redirect("magnet:?xt=urn:btih:ABCDEFGH")]).await;
        let result = fetch(&stub.prowlarr(), &format!("{}/f", stub.base_url)).await;
        assert!(matches!(result, Err(CoreError::Indexer)));
        stub.task.abort();
    }

    #[tokio::test]
    async fn api_key_header_goes_only_to_prowlarr() {
        let other = raw_stub(vec![file_reply(b"d4:infodee")]).await;
        let stub = raw_stub(vec![redirect(&format!("{}/other.torrent", other.base_url))]).await;
        let torrent = fetch(&stub.prowlarr(), &format!("{}/f", stub.base_url)).await;
        assert!(matches!(
            torrent.map(|t| t.source),
            Ok(TorrentSource::File(_))
        ));
        assert!(has_key(&stub.heads.lock().expect("lock")[0]));
        assert!(!has_key(&other.heads.lock().expect("lock")[0]));
        stub.task.abort();
        other.task.abort();
    }

    #[tokio::test]
    async fn redirect_failures_do_not_echo_the_url_or_key() {
        let secret = "http://127.0.0.1:1/secret-path?apikey=hunter2";
        let ftp = "ftp://127.0.0.1/secret-path?apikey=hunter2";
        for location in [ftp, secret, "/loop"] {
            let hops = if location == "/loop" { 6 } else { 1 };
            let stub = raw_stub(vec![redirect(location); hops]).await;
            let error = fetch(&stub.prowlarr(), &format!("{}/f", stub.base_url))
                .await
                .expect_err("refused");
            for text in [format!("{error}"), format!("{error:?}")] {
                assert!(
                    !text.contains("secret-path") && !text.contains(KEY),
                    "{text}"
                );
            }
            stub.task.abort();
        }
    }

    #[tokio::test]
    async fn at_most_five_redirects_are_followed() {
        for (hops, accepted) in [(5, true), (6, false)] {
            let mut replies = vec![redirect("/next"); hops];
            replies.push(file_reply(b"d4:infodee"));
            let stub = raw_stub(replies).await;
            let result = fetch(&stub.prowlarr(), &format!("{}/f", stub.base_url)).await;
            assert_eq!(result.is_ok(), accepted, "{hops} redirects");
            stub.task.abort();
        }
    }

    #[tokio::test]
    async fn every_enabled_indexer_is_asked_at_the_same_time() {
        let held = |count| {
            move |id: &str, kind: &str| Reply {
                hold: Hold::Until(count),
                ..now(200, release(&format!("{id} {kind}")))
            }
        };
        let limit = Duration::from_secs(3);

        let stub = indexers(NINE_AND_TWO, held(4)).await;
        let found = search(&stub.limited(limit)).await.expect("episode");
        let expected = ["9 tvsearch", "2 tvsearch", "9 search", "2 search"];
        assert_eq!(titles(&found), expected);
        assert_eq!(stub.searches().len(), 4);

        let stub = indexers(NINE_AND_TWO, held(4)).await;
        let found = search_movie(&stub.limited(limit)).await.expect("movie");
        let expected = ["9 movie", "2 movie", "9 search", "2 search"];
        assert_eq!(titles(&found), expected);
        assert_eq!(stub.searches().len(), 4);

        let stub = indexers(NINE_AND_TWO, held(2)).await;
        let found = search_album(&stub.limited(limit)).await.expect("album");
        assert_eq!(titles(&found), ["9 search", "2 search"]);
        assert_eq!(stub.searches().len(), 2);
    }

    #[tokio::test]
    async fn an_indexer_that_hangs_or_fails_does_not_lose_the_others() {
        let limit = Duration::from_secs(1);
        for (name, bad) in [
            ("hang", hang()),
            ("500", now(500, "[]")),
            ("401", now(401, "[]")),
            ("not json", now(200, "not json")),
        ] {
            let stub = indexers(NINE_AND_TWO, move |id, kind| {
                if id == "9" {
                    bad
                } else {
                    now(200, release(&format!("{id} {kind}")))
                }
            })
            .await;
            let start = Instant::now();
            let found = search(&stub.limited(limit)).await.expect(name);
            assert_eq!(titles(&found), ["2 tvsearch", "2 search"], "{name}");
            if name == "hang" {
                let took = start.elapsed();
                assert!(took >= limit, "{took:?}");
            }
        }
    }

    #[test]
    fn searches_wait_thirty_seconds() {
        let prowlarr = Prowlarr::new("http://127.0.0.1:1", KEY).expect("client");
        assert_eq!(prowlarr.search_timeout, Duration::from_secs(30));
    }

    #[tokio::test]
    async fn one_empty_answer_is_enough_for_an_empty_result() {
        let stub = indexers(NINE_AND_TWO, |id, _| {
            now(if id == "9" { 500 } else { 200 }, "[]")
        })
        .await;
        let found = search(&stub.prowlarr()).await.expect("search");
        assert_eq!(found.len(), 0);
    }

    #[tokio::test]
    async fn no_text_answer_is_an_indexer_error() {
        let stub = indexers(NINE_AND_TWO, |_, kind| {
            now(if kind == "search" { 500 } else { 200 }, BY_ID)
        })
        .await;
        let result = search(&stub.prowlarr()).await;
        assert!(matches!(result, Err(CoreError::Indexer)), "{result:?}");
        assert_eq!(stub.searches().len(), 4);
    }

    #[tokio::test]
    async fn an_unreadable_indexer_list_is_an_indexer_error() {
        let limit = Duration::from_secs(1);
        for (name, list) in [
            ("500", now(500, "[]")),
            ("401", now(401, "[]")),
            ("not json", now(200, "not json")),
            ("no enable", now(200, r#"[{"id":1}]"#)),
            ("hang", hang()),
        ] {
            let stub = stub(move |url| {
                if url.path() == "/api/v1/indexer" {
                    list
                } else {
                    now(200, "[]")
                }
            })
            .await;
            let start = Instant::now();
            let result = search(&stub.limited(limit)).await;
            assert!(matches!(result, Err(CoreError::Indexer)), "{name}");
            assert_eq!(stub.searches().len(), 0, "{name}");
            if name == "hang" {
                let took = start.elapsed();
                assert!(took >= limit, "{took:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_disabled_indexer_is_not_asked() {
        let list = r#"[{"id":1,"enable":true},{"id":2,"enable":false},{"id":3,"enable":true}]"#;
        let stub = indexers(list, |_, _| now(200, "[]")).await;
        search_album(&stub.prowlarr()).await.expect("search");
        let searches = stub.searches();
        let asked: Vec<_> = searches
            .iter()
            .map(|url| param(url, "indexerIds"))
            .collect();
        assert_eq!(asked, ["1", "3"]);
    }

    #[tokio::test]
    async fn no_enabled_indexer_finds_nothing() {
        for list in ["[]", r#"[{"id":1,"enable":false}]"#] {
            let stub = indexers(list, |_, _| now(200, "[]")).await;
            let found = search(&stub.prowlarr()).await.expect(list);
            assert!(found.is_empty(), "{list}");
            assert_eq!(stub.searches().len(), 0, "{list}");
        }
    }

    #[tokio::test]
    async fn results_keep_the_order_of_the_indexer_list() {
        for slow in ["9", "2"] {
            let stub = indexers(NINE_AND_TWO, move |id, kind| {
                let delay = if id == slow { 100 } else { 0 };
                Reply {
                    hold: Hold::For(Duration::from_millis(delay)),
                    ..now(200, release(&format!("{id} {kind}")))
                }
            })
            .await;
            let found = search(&stub.prowlarr()).await.expect("search");
            let expected = ["9 tvsearch", "2 tvsearch", "9 search", "2 search"];
            assert_eq!(titles(&found), expected, "{slow} is slow");
        }
    }

    #[tokio::test]
    async fn the_search_limit_does_not_cut_a_torrent_fetch() {
        let stub = stub(|_| Reply {
            hold: Hold::For(Duration::from_millis(300)),
            ..now(200, "d8:announce10:http://t/a4:infod6:lengthi1e4:name1:aee")
        })
        .await;
        let prowlarr = stub.limited(Duration::from_millis(100));
        let torrent = fetch(&prowlarr, &format!("{}/f", stub.base_url)).await;
        assert!(matches!(
            torrent.map(|t| t.source),
            Ok(TorrentSource::File(_))
        ));
    }

    #[tokio::test]
    async fn a_later_search_asks_a_recovered_indexer_again() {
        let lists = Arc::new(AtomicUsize::new(0));
        let asked = Arc::clone(&lists);
        let stub = stub(move |url| {
            if url.path() == "/api/v1/indexer" {
                return if asked.fetch_add(1, Ordering::SeqCst) == 0 {
                    now(200, NINE_AND_TWO)
                } else {
                    let three =
                        r#"[{"id":9,"enable":true},{"id":2,"enable":true},{"id":5,"enable":true}]"#;
                    now(200, three)
                };
            }
            let id = param(url, "indexerIds");
            if id == "9" && asked.load(Ordering::SeqCst) == 1 {
                now(500, "[]")
            } else {
                now(200, release(&id))
            }
        })
        .await;
        let prowlarr = stub.prowlarr();
        let first = search_album(&prowlarr).await.expect("first");
        assert_eq!(titles(&first), ["2"]);
        let second = search_album(&prowlarr).await.expect("second");
        assert_eq!(titles(&second), ["9", "2", "5"]);
        assert_eq!(lists.load(Ordering::SeqCst), 2);
    }
}
