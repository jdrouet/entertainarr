//! `MusicBrainz` adapter for the core `MusicMetadata` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::time::Duration;

use entertainarr_core::{
    ArtistSummary, CountryCode, Error as CoreError, MusicBrainzId, MusicMetadata,
};
use reqwest::Response;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::sync::Mutex;
use tokio::time::Instant;

const USER_AGENT: &str = concat!(
    "entertainarr/",
    env!("CARGO_PKG_VERSION"),
    " ( https://github.com/jdrouet/entertainarr )"
);
const TIMEOUT: Duration = Duration::from_secs(10);
/// `MusicBrainz` allows one request per second (ADR-0005).
const INTERVAL: Duration = Duration::from_secs(1);
const LUCENE_SPECIAL: &str = r#"+-&|!(){}[]^"~*?:\/"#;
const LUCENE_WORDS: [&str; 3] = ["AND", "OR", "NOT"];

/// The HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Error(#[from] reqwest::Error);

/// Reads Artist and Album data from `MusicBrainz`. The one-request-per-second
/// limit holds per instance, so build one per process.
#[derive(Debug)]
pub struct MusicBrainz {
    client: reqwest::Client,
    base_url: String,
    throttle: Throttle,
}

/// Lets one request start per `interval`. Waiting callers go in arrival order.
#[derive(Debug)]
struct Throttle {
    interval: Duration,
    last_start: Mutex<Option<Instant>>,
}

impl Throttle {
    async fn ready(&self) {
        let mut last_start = self.last_start.lock().await;
        if let Some(at) = *last_start {
            tokio::time::sleep_until(at + self.interval).await;
        }
        *last_start = Some(Instant::now());
    }
}

impl MusicBrainz {
    /// # Errors
    /// Returns an error if the HTTP client cannot be built.
    pub fn new(base_url: &str) -> Result<Self, Error> {
        Self::with_limits(base_url, TIMEOUT, INTERVAL)
    }

    fn with_limits(base_url: &str, timeout: Duration, interval: Duration) -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(timeout)
                .build()?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            throttle: Throttle {
                interval,
                last_start: Mutex::new(None),
            },
        })
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Response, CoreError> {
        self.throttle.ready().await;
        self.client
            .get(format!("{}{path}", self.base_url))
            .query(query)
            .query(&[("fmt", "json")])
            .send()
            .await
            .map_err(|_| CoreError::Metadata)
    }
}

/// Only a 2xx answer counts: a 3xx that was not followed is not a result.
async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, CoreError> {
    if !response.status().is_success() {
        return Err(CoreError::Metadata);
    }
    response.json().await.map_err(|_| CoreError::Metadata)
}

/// Makes the text a plain Lucene query: special characters are escaped and a bare
/// `AND`, `OR` or `NOT` is lowercased so it is not an operator.
fn escape(query: &str) -> String {
    fn push_word(out: &mut String, word: &mut String) {
        if LUCENE_WORDS.contains(&word.as_str()) {
            out.push_str(&word.to_lowercase());
        } else {
            for c in word.chars() {
                if LUCENE_SPECIAL.contains(c) {
                    out.push('\\');
                }
                out.push(c);
            }
        }
        word.clear();
    }
    let mut out = String::with_capacity(query.len());
    let mut word = String::new();
    for c in query.chars() {
        if c.is_whitespace() {
            push_word(&mut out, &mut word);
            out.push(c);
        } else {
            word.push(c);
        }
    }
    push_word(&mut out, &mut word);
    out
}

fn artist_summary(raw: RawArtist) -> Option<ArtistSummary> {
    Some(ArtistSummary {
        id: MusicBrainzId::parse(&raw.id)?,
        name: raw.name,
        kind: raw.kind.filter(|kind| !kind.is_empty()),
        country: raw.country.as_deref().and_then(CountryCode::parse),
        disambiguation: raw.disambiguation.filter(|text| !text.is_empty()),
    })
}

impl MusicMetadata for MusicBrainz {
    async fn search_artists(&self, query: &str) -> Result<Vec<ArtistSummary>, CoreError> {
        let q = escape(query);
        let response = self.get("/ws/2/artist", &[("query", q.as_str())]).await?;
        let page: ArtistSearchPage = decode(response).await?;
        Ok(page
            .artists
            .into_iter()
            .filter_map(artist_summary)
            .collect())
    }
}

#[derive(Deserialize)]
struct ArtistSearchPage {
    artists: Vec<RawArtist>,
}

#[derive(Deserialize)]
struct RawArtist {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    country: Option<String>,
    disambiguation: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::{Arc, Mutex};

    use reqwest::Url;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::*;

    const STEP: Duration = Duration::from_secs(5);
    const VALID_BODY: &str =
        r#"{"artists":[{"id":"0383dadf-2a4e-4d10-a46a-e9e041da8eb3","name":"Queen"}]}"#;

    type Route = (u16, &'static str);

    struct Request {
        target: String,
        user_agent: Option<String>,
    }

    struct Stub {
        base_url: String,
        requests: Arc<Mutex<Vec<Request>>>,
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

    // Serves by request index, so the tests also check the request order.
    async fn serve(listener: TcpListener, routes: Vec<Route>, requests: Arc<Mutex<Vec<Request>>>) {
        for (status, body) in routes {
            let (mut stream, _) = within(listener.accept()).await.expect("accept");
            let head = read_head(&mut stream).await;
            let target = head
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .expect("request target")
                .to_owned();
            let user_agent = head.lines().skip(1).find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("user-agent")
                    .then(|| value.trim().to_owned())
            });
            requests
                .lock()
                .expect("lock")
                .push(Request { target, user_agent });
            let response = format!(
                "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            within(stream.write_all(response.as_bytes()))
                .await
                .expect("write");
            within(stream.shutdown()).await.expect("shutdown");
        }
    }

    async fn stub(routes: Vec<Route>) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn(serve(listener, routes, Arc::clone(&requests)));
        Stub {
            base_url,
            requests,
            task,
        }
    }

    impl Stub {
        fn client(&self) -> MusicBrainz {
            MusicBrainz::with_limits(&format!("{}/", self.base_url), TIMEOUT, Duration::ZERO)
                .expect("client")
        }

        async fn finish(self) -> Vec<Request> {
            within(self.task).await.expect("stub task");
            std::mem::take(&mut *self.requests.lock().expect("lock"))
        }
    }

    fn query_pairs(target: &str) -> Vec<(String, String)> {
        let url = Url::parse(&format!("http://x{target}")).expect("url");
        url.query_pairs().into_owned().collect()
    }

    fn id(text: &str) -> MusicBrainzId {
        MusicBrainzId::parse(text).expect("id")
    }

    #[tokio::test]
    async fn artist_search_maps_type_country_and_disambiguation_and_skips_bad_ids() {
        let input = r#"AC/DC: "Live" & more"#;
        let stub = stub(vec![(
            200,
            r#"{"count":4,"artists":[
                {"id":"A74B1B7F-71A5-4011-9441-D0B5E4122711","name":"Radiohead","score":100,
                    "type":"Group","country":"GB","disambiguation":"UK rock band"},
                {"id":"not-a-uuid","name":"Broken"},
                {"id":"8bfac288-ccc5-448d-9573-c33ea2aa5c30","name":"Bare",
                    "type":"","country":"","disambiguation":""},
                {"id":"0383dadf-2a4e-4d10-a46a-e9e041da8eb3","name":"Plain"}]}"#,
        )])
        .await;
        let found = within(stub.client().search_artists(input))
            .await
            .expect("search");
        assert_eq!(
            found,
            [
                ArtistSummary {
                    id: id("a74b1b7f-71a5-4011-9441-d0b5e4122711"),
                    name: "Radiohead".to_owned(),
                    kind: Some("Group".to_owned()),
                    country: CountryCode::parse("GB"),
                    disambiguation: Some("UK rock band".to_owned()),
                },
                ArtistSummary {
                    id: id("8bfac288-ccc5-448d-9573-c33ea2aa5c30"),
                    name: "Bare".to_owned(),
                    kind: None,
                    country: None,
                    disambiguation: None,
                },
                ArtistSummary {
                    id: id("0383dadf-2a4e-4d10-a46a-e9e041da8eb3"),
                    name: "Plain".to_owned(),
                    kind: None,
                    country: None,
                    disambiguation: None,
                },
            ]
        );
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 1);
        let target = &requests[0].target;
        assert_eq!(target.split('?').next(), Some("/ws/2/artist"));
        assert_eq!(
            query_pairs(target),
            [
                (
                    "query".to_owned(),
                    r#"AC\/DC\: \"Live\" \& more"#.to_owned()
                ),
                ("fmt".to_owned(), "json".to_owned()),
            ]
        );
        assert_eq!(
            requests[0].user_agent,
            Some(format!(
                "entertainarr/{} ( https://github.com/jdrouet/entertainarr )",
                env!("CARGO_PKG_VERSION")
            ))
        );
    }

    #[test]
    fn escape_marks_every_lucene_operator() {
        for (input, expected) in [
            ("+", r"\+"),
            ("-", r"\-"),
            ("&", r"\&"),
            ("|", r"\|"),
            ("!", r"\!"),
            ("(", r"\("),
            (")", r"\)"),
            ("{", r"\{"),
            ("}", r"\}"),
            ("[", r"\["),
            ("]", r"\]"),
            ("^", r"\^"),
            ("\"", "\\\""),
            ("~", r"\~"),
            ("*", r"\*"),
            ("?", r"\?"),
            (":", r"\:"),
            ("\\", r"\\"),
            ("/", r"\/"),
            ("a b", "a b"),
            ("AND OR NOT", "and or not"),
            ("and", "and"),
            ("ANDY", "ANDY"),
            ("NOTE", "NOTE"),
            ("Or", "Or"),
        ] {
            assert_eq!(escape(input), expected, "{input}");
        }
    }

    #[tokio::test]
    async fn artist_search_failures_are_metadata_errors() {
        let rows: [(&str, Route); 5] = [
            ("500 with a valid body", (500, VALID_BODY)),
            ("body is not JSON", (200, "not json")),
            ("body without artists", (200, r#"{"count":0}"#)),
            ("503", (503, "{}")),
            ("300 with a valid body", (300, VALID_BODY)),
        ];
        for (name, route) in rows {
            let stub = stub(vec![route]).await;
            let result = within(stub.client().search_artists("x")).await;
            assert!(matches!(result, Err(CoreError::Metadata)), "{name}");
            stub.finish().await;
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        drop(listener);
        let client = MusicBrainz::new(&base_url).expect("client");
        assert!(matches!(
            within(client.search_artists("x")).await,
            Err(CoreError::Metadata)
        ));
    }

    #[tokio::test]
    async fn hung_musicbrainz_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let hold = tokio::spawn(async move {
            let _held = listener.accept().await;
            tokio::time::sleep(STEP).await;
        });
        let client =
            MusicBrainz::with_limits(&base_url, Duration::from_millis(200), Duration::ZERO)
                .expect("client");
        assert!(matches!(
            within(client.search_artists("x")).await,
            Err(CoreError::Metadata)
        ));
        hold.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn requests_start_one_second_apart() {
        let client = MusicBrainz::new("http://127.0.0.1:9").expect("client");
        let start = Instant::now();
        for seconds in 0..3 {
            client.throttle.ready().await;
            assert_eq!(start.elapsed(), Duration::from_secs(seconds));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_callers_start_in_turn() {
        let client = MusicBrainz::new("http://127.0.0.1:9").expect("client");
        let start = Instant::now();
        let stamp = || async {
            client.throttle.ready().await;
            start.elapsed()
        };
        let stamps = within(async { tokio::join!(stamp(), stamp(), stamp(), stamp()) }).await;
        assert_eq!(
            stamps,
            (
                Duration::ZERO,
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(3)
            )
        );
    }

    #[tokio::test]
    async fn every_request_waits_its_turn() {
        let stub = stub(vec![(200, VALID_BODY), (200, VALID_BODY)]).await;
        let client = MusicBrainz::with_limits(&stub.base_url, TIMEOUT, Duration::from_millis(200))
            .expect("client");
        let start = Instant::now();
        within(client.search_artists("x")).await.expect("first");
        within(client.search_artists("x")).await.expect("second");
        assert!(start.elapsed() >= Duration::from_millis(200));
        assert_eq!(stub.finish().await.len(), 2);
    }
}
