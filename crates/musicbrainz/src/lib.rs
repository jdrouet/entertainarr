//! `MusicBrainz` adapter for the core `MusicMetadata` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::sync::Arc;
use std::time::Duration;

use entertainarr_core::{
    Album, Artist, ArtistSummary, CountryCode, Error as CoreError, MusicBrainzId, MusicMetadata,
};
use reqwest::{Response, StatusCode};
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

/// Reads Artist and Album data from `MusicBrainz`. The one-request-per-second limit holds
/// per instance and its clones share it, so build one per process and clone it.
#[derive(Debug, Clone)]
pub struct MusicBrainz {
    client: reqwest::Client,
    base_url: String,
    throttle: Arc<Throttle>,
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
            throttle: Arc::new(Throttle {
                interval,
                last_start: Mutex::new(None),
            }),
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

/// Only a release group of primary type Album with no secondary type is an Album.
fn album(raw: RawReleaseGroup) -> Option<Album> {
    if raw.primary_type.as_deref() != Some("Album") || !raw.secondary_types.is_empty() {
        return None;
    }
    Some(Album {
        id: MusicBrainzId::parse(&raw.id)?,
        title: raw.title,
        year: raw
            .first_release_date
            .as_deref()
            .and_then(|date| date.get(..4))
            .and_then(|year| year.parse().ok()),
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

    async fn artist(&self, id: &MusicBrainzId) -> Result<Option<Artist>, CoreError> {
        let response = self
            .get(&format!("/ws/2/artist/{}", id.as_str()), &[])
            .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let summary = artist_summary(decode(response).await?).ok_or(CoreError::Metadata)?;
        let mut albums = Vec::new();
        let mut offset = 0_usize;
        loop {
            let offset_text = offset.to_string();
            let query = [
                ("artist", id.as_str()),
                ("type", "album"),
                ("limit", "100"),
                ("offset", offset_text.as_str()),
            ];
            let response = self.get("/ws/2/release-group", &query).await?;
            let page: ReleaseGroupPage = decode(response).await?;
            if page.release_groups.is_empty() {
                break;
            }
            offset += page.release_groups.len();
            albums.extend(page.release_groups.into_iter().filter_map(album));
            if offset >= page.release_group_count {
                break;
            }
        }
        Ok(Some(Artist { summary, albums }))
    }

    async fn track_counts(&self, album: &MusicBrainzId) -> Result<Vec<u32>, CoreError> {
        let mut counts = Vec::new();
        let mut offset = 0_usize;
        loop {
            let offset_text = offset.to_string();
            let query = [
                ("release-group", album.as_str()),
                ("inc", "media"),
                ("limit", "100"),
                ("offset", offset_text.as_str()),
            ];
            let response = self.get("/ws/2/release", &query).await?;
            if response.status() == StatusCode::NOT_FOUND {
                return Ok(Vec::new());
            }
            let page: ReleasePage = decode(response).await?;
            if page.releases.is_empty() {
                break;
            }
            offset += page.releases.len();
            for release in &page.releases {
                let total = release
                    .media
                    .iter()
                    .try_fold(0_u32, |total, medium| total.checked_add(medium.track_count))
                    .ok_or(CoreError::Metadata)?;
                counts.push(total);
            }
            if offset >= page.release_count {
                break;
            }
        }
        Ok(counts)
    }
}

#[derive(Deserialize)]
struct ArtistSearchPage {
    artists: Vec<RawArtist>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct ReleaseGroupPage {
    release_group_count: usize,
    release_groups: Vec<RawReleaseGroup>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct RawReleaseGroup {
    id: String,
    title: String,
    primary_type: Option<String>,
    #[serde(default)]
    secondary_types: Vec<String>,
    first_release_date: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct ReleasePage {
    release_count: usize,
    releases: Vec<RawRelease>,
}

#[derive(Deserialize)]
struct RawRelease {
    media: Vec<RawMedium>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct RawMedium {
    track_count: u32,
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

    const RADIOHEAD: &str = "a74b1b7f-71a5-4011-9441-d0b5e4122711";
    const ARTIST_BODY: &str = r#"{"id":"a74b1b7f-71a5-4011-9441-d0b5e4122711","name":"Radiohead","type":"Group","country":"GB","disambiguation":"UK rock band"}"#;
    const NO_ALBUMS: &str = r#"{"release-group-count":0,"release-groups":[]}"#;
    const PABLO_HONEY: &str = "b84ee12a-09ef-421b-82de-0441a926375b";
    const KID_A: &str = "0a1b2c3d-1111-4111-8111-111111111111";
    const AMNESIAC: &str = "9f8e7d6c-2222-4222-8222-222222222222";
    const HAIL: &str = "1c2d3e4f-3333-4333-8333-333333333333";
    const IN_RAINBOWS: &str = "e5f6a7b8-4444-4444-8444-444444444444";
    const THE_BENDS: &str = "3d4e5f6a-5555-4555-8555-555555555555";
    const P_ONE: &str = r#"{"release-group-count":1,"release-groups":[
        {"id":"b84ee12a-09ef-421b-82de-0441a926375b","title":"Pablo Honey",
            "primary-type":"Album","secondary-types":[],"first-release-date":"1993-02-22"}]}"#;
    const P_ONE_OF_TWO: &str = r#"{"release-group-count":2,"release-groups":[
        {"id":"b84ee12a-09ef-421b-82de-0441a926375b","title":"Pablo Honey",
            "primary-type":"Album","secondary-types":[],"first-release-date":"1993-02-22"}]}"#;
    const PAGE_ONE: &str = r#"{"release-group-count":10,"release-groups":[
        {"id":"b84ee12a-09ef-421b-82de-0441a926375b","title":"Pablo Honey",
            "primary-type":"Album","secondary-types":[],"first-release-date":"1993-02-22"},
        {"id":"c1111111-1111-4111-8111-111111111111","title":"My Iron Lung",
            "primary-type":"EP","secondary-types":[],"first-release-date":"1994"},
        {"id":"c2222222-2222-4222-8222-222222222222","title":"I Might Be Wrong",
            "primary-type":"Album","secondary-types":["Live"],"first-release-date":"2001"}]}"#;
    const PAGE_TWO: &str = r#"{"release-group-count":10,"release-groups":[
        {"id":"0a1b2c3d-1111-4111-8111-111111111111","title":"Kid A",
            "primary-type":"Album","first-release-date":"2000-10-02"},
        {"id":"not-a-uuid","title":"Broken",
            "primary-type":"Album","secondary-types":[],"first-release-date":"2001"},
        {"id":"c3333333-3333-4333-8333-333333333333","title":"Untyped",
            "primary-type":null,"secondary-types":[],"first-release-date":"2002"},
        {"id":"9f8e7d6c-2222-4222-8222-222222222222","title":"Amnesiac",
            "primary-type":"Album","secondary-types":[],"first-release-date":""},
        {"id":"1c2d3e4f-3333-4333-8333-333333333333","title":"Hail to the Thief",
            "primary-type":"Album","secondary-types":[],"first-release-date":"200"},
        {"id":"e5f6a7b8-4444-4444-8444-444444444444","title":"In Rainbows",
            "primary-type":"Album","secondary-types":[],"first-release-date":"20x7-10-10"},
        {"id":"3d4e5f6a-5555-4555-8555-555555555555","title":"The Bends",
            "primary-type":"Album","secondary-types":[]}]}"#;

    const RELEASES_ONE: &str = r#"{"release-count":3,"releases":[
        {"id":"r1","media":[{"track-count":10},{"track-count":2}]},
        {"id":"r2","media":[{"track-count":9}]}]}"#;
    const RELEASES_TWO: &str = r#"{"release-count":3,"releases":[
        {"id":"r3","media":[{"track-count":14}]}]}"#;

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

    fn radiohead() -> ArtistSummary {
        ArtistSummary {
            id: id(RADIOHEAD),
            name: "Radiohead".to_owned(),
            kind: Some("Group".to_owned()),
            country: CountryCode::parse("GB"),
            disambiguation: Some("UK rock band".to_owned()),
        }
    }

    fn expected_album(album_id: &str, title: &str, year: Option<u16>) -> Album {
        Album {
            id: id(album_id),
            title: title.to_owned(),
            year,
        }
    }

    fn release_groups_query(offset: &str) -> Vec<(String, String)> {
        [
            ("artist", RADIOHEAD),
            ("type", "album"),
            ("limit", "100"),
            ("offset", offset),
            ("fmt", "json"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .to_vec()
    }

    fn releases_query(offset: &str) -> Vec<(String, String)> {
        [
            ("release-group", KID_A),
            ("inc", "media"),
            ("limit", "100"),
            ("offset", offset),
            ("fmt", "json"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .to_vec()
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
        let stub = stub(vec![
            (200, VALID_BODY),
            (200, ARTIST_BODY),
            (200, NO_ALBUMS),
        ])
        .await;
        let client = MusicBrainz::with_limits(&stub.base_url, TIMEOUT, Duration::from_millis(200))
            .expect("client");
        let start = Instant::now();
        within(client.search_artists("x")).await.expect("search");
        within(client.artist(&id(RADIOHEAD))).await.expect("artist");
        assert!(start.elapsed() >= Duration::from_millis(400));
        assert_eq!(stub.finish().await.len(), 3);
    }

    #[tokio::test]
    async fn artist_albums_span_pages_without_other_types_or_secondary_types() {
        let stub = stub(vec![(200, ARTIST_BODY), (200, PAGE_ONE), (200, PAGE_TWO)]).await;
        let artist = within(stub.client().artist(&id(RADIOHEAD)))
            .await
            .expect("artist");
        assert_eq!(
            artist,
            Some(Artist {
                summary: radiohead(),
                albums: vec![
                    expected_album(PABLO_HONEY, "Pablo Honey", Some(1993)),
                    expected_album(KID_A, "Kid A", Some(2000)),
                    expected_album(AMNESIAC, "Amnesiac", None),
                    expected_album(HAIL, "Hail to the Thief", None),
                    expected_album(IN_RAINBOWS, "In Rainbows", None),
                    expected_album(THE_BENDS, "The Bends", None),
                ],
            })
        );
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 3);
        let lookup = &requests[0].target;
        assert_eq!(
            lookup.split('?').next(),
            Some(format!("/ws/2/artist/{RADIOHEAD}").as_str())
        );
        assert_eq!(query_pairs(lookup), [("fmt".to_owned(), "json".to_owned())]);
        for (request, offset) in [(&requests[1], "0"), (&requests[2], "3")] {
            assert_eq!(
                request.target.split('?').next(),
                Some("/ws/2/release-group")
            );
            assert_eq!(query_pairs(&request.target), release_groups_query(offset));
        }
    }

    #[tokio::test]
    async fn unknown_artist_is_none() {
        let stub = stub(vec![(404, r#"{"error":"Not Found"}"#)]).await;
        let artist = within(stub.client().artist(&id(RADIOHEAD)))
            .await
            .expect("artist");
        assert_eq!(artist, None);
        assert_eq!(stub.finish().await.len(), 1);
    }

    #[tokio::test]
    async fn empty_page_ends_the_album_listing() {
        let stub = stub(vec![
            (200, ARTIST_BODY),
            (
                200,
                r#"{"release-group-count":5,"release-groups":[
                    {"id":"b84ee12a-09ef-421b-82de-0441a926375b","title":"Pablo Honey",
                        "primary-type":"Album","secondary-types":[],"first-release-date":"1993-02-22"}]}"#,
            ),
            (200, r#"{"release-group-count":5,"release-groups":[]}"#),
        ])
        .await;
        let artist = within(stub.client().artist(&id(RADIOHEAD)))
            .await
            .expect("artist")
            .expect("found");
        assert_eq!(
            artist.albums,
            [expected_album(PABLO_HONEY, "Pablo Honey", Some(1993))]
        );
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 3);
        assert_eq!(query_pairs(&requests[2].target), release_groups_query("1"));
    }

    #[tokio::test]
    async fn merged_artist_keeps_the_current_id_and_pages_by_the_requested_one() {
        const OLD: &str = "11111111-2222-4333-8444-555555555555";
        let stub = stub(vec![(200, ARTIST_BODY), (200, NO_ALBUMS)]).await;
        let artist = within(stub.client().artist(&id(OLD)))
            .await
            .expect("artist");
        assert_eq!(
            artist,
            Some(Artist {
                summary: radiohead(),
                albums: vec![],
            })
        );
        let requests = stub.finish().await;
        assert_eq!(
            requests[0].target.split('?').next(),
            Some(format!("/ws/2/artist/{OLD}").as_str())
        );
        assert!(query_pairs(&requests[1].target).contains(&("artist".to_owned(), OLD.to_owned())));
    }

    #[tokio::test]
    async fn artist_failures_are_metadata_errors() {
        let rows: [(&str, Vec<Route>); 10] = [
            ("lookup 500", vec![(500, ARTIST_BODY)]),
            ("lookup not JSON", vec![(200, "not json")]),
            (
                "lookup with a bad id",
                vec![(200, r#"{"id":"not-a-uuid","name":"X"}"#)],
            ),
            ("page unreachable", vec![(200, ARTIST_BODY)]),
            ("page 500", vec![(200, ARTIST_BODY), (500, P_ONE)]),
            ("page 404", vec![(200, ARTIST_BODY), (404, P_ONE)]),
            ("page not JSON", vec![(200, ARTIST_BODY), (200, "not json")]),
            (
                "page without release-groups",
                vec![(200, ARTIST_BODY), (200, r#"{"release-group-count":0}"#)],
            ),
            (
                "page without release-group-count",
                vec![(200, ARTIST_BODY), (200, r#"{"release-groups":[]}"#)],
            ),
            (
                "second page not JSON",
                vec![(200, ARTIST_BODY), (200, P_ONE_OF_TWO), (200, "not json")],
            ),
        ];
        for (name, routes) in rows {
            let stub = stub(routes).await;
            let result = within(stub.client().artist(&id(RADIOHEAD))).await;
            assert!(matches!(result, Err(CoreError::Metadata)), "{name}");
            stub.finish().await;
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        drop(listener);
        let client = MusicBrainz::with_limits(&base_url, TIMEOUT, Duration::ZERO).expect("client");
        assert!(matches!(
            within(client.artist(&id(RADIOHEAD))).await,
            Err(CoreError::Metadata)
        ));
    }

    #[tokio::test]
    async fn track_counts_span_pages_and_add_up_media() {
        let stub = stub(vec![(200, RELEASES_ONE), (200, RELEASES_TWO)]).await;
        let counts = within(stub.client().track_counts(&id(KID_A)))
            .await
            .expect("counts");
        assert_eq!(counts, [12, 9, 14]);
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 2);
        for (request, offset) in [(&requests[0], "0"), (&requests[1], "2")] {
            assert_eq!(request.target.split('?').next(), Some("/ws/2/release"));
            assert_eq!(query_pairs(&request.target), releases_query(offset));
        }
    }

    #[tokio::test]
    async fn release_without_media_counts_zero_and_empty_page_ends_listing() {
        let stub = stub(vec![
            (200, r#"{"release-count":5,"releases":[{"media":[]}]}"#),
            (200, r#"{"release-count":5,"releases":[]}"#),
        ])
        .await;
        let counts = within(stub.client().track_counts(&id(KID_A)))
            .await
            .expect("counts");
        assert_eq!(counts, [0]);
        assert_eq!(stub.finish().await.len(), 2);
    }

    #[tokio::test]
    async fn unknown_album_has_no_track_counts() {
        let stub = stub(vec![(404, r#"{"error":"Not Found"}"#)]).await;
        let counts = within(stub.client().track_counts(&id(KID_A)))
            .await
            .expect("counts");
        assert_eq!(counts, Vec::<u32>::new());
        assert_eq!(stub.finish().await.len(), 1);
    }

    #[tokio::test]
    async fn track_count_failures_are_metadata_errors() {
        let rows: [(&str, Vec<Route>); 8] = [
            (
                "track counts overflow",
                vec![(
                    200,
                    r#"{"release-count":1,"releases":[{"media":[{"track-count":4294967295},{"track-count":4294967295}]}]}"#,
                )],
            ),
            ("500", vec![(500, RELEASES_ONE)]),
            ("not JSON", vec![(200, "not json")]),
            ("no releases", vec![(200, r#"{"release-count":0}"#)]),
            ("no release-count", vec![(200, r#"{"releases":[]}"#)]),
            (
                "release without media",
                vec![(200, r#"{"release-count":1,"releases":[{}]}"#)],
            ),
            (
                "medium without track-count",
                vec![(200, r#"{"release-count":1,"releases":[{"media":[{}]}]}"#)],
            ),
            (
                "second page 500",
                vec![(200, RELEASES_ONE), (500, RELEASES_TWO)],
            ),
        ];
        for (name, routes) in rows {
            let stub = stub(routes).await;
            let result = within(stub.client().track_counts(&id(KID_A))).await;
            assert!(matches!(result, Err(CoreError::Metadata)), "{name}");
            stub.finish().await;
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        drop(listener);
        let client = MusicBrainz::with_limits(&base_url, TIMEOUT, Duration::ZERO).expect("client");
        assert!(matches!(
            within(client.track_counts(&id(KID_A))).await,
            Err(CoreError::Metadata)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn clones_share_the_request_limit() {
        let a = MusicBrainz::new("http://127.0.0.1:9").expect("client");
        let b = a.clone();
        let start = Instant::now();
        a.throttle.ready().await;
        b.throttle.ready().await;
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }
}
