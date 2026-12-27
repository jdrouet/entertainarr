//! TMDB adapter for the core `Metadata` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::collections::BTreeSet;
use std::fmt;
use std::time::Duration;

use entertainarr_core::{
    AirDate, CountryCode, Episode, EpisodeNumber, Error as CoreError, Metadata, Movie,
    MovieSummary, Person, PersonSummary, SeasonNumber, Show, ShowSummary, ShowsByYear, TmdbId,
    TvdbId, TvdbLookup,
};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;

const POSTER_BASE: &str = "https://image.tmdb.org/t/p/w342";
const PROFILE_BASE: &str = "https://image.tmdb.org/t/p/w185";
const DIRECTOR: &str = "Director";
const TIMEOUT: Duration = Duration::from_secs(10);

/// The HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct Error(#[from] reqwest::Error);

/// Reads Show, Movie and Person data from TMDB with an API Read Access Token.
pub struct Tmdb {
    client: reqwest::Client,
    base_url: String,
    token: String,
}

impl fmt::Debug for Tmdb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tmdb")
            .field("base_url", &self.base_url)
            .field("token", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Tmdb {
    /// # Errors
    /// Returns an error if the HTTP client cannot be built.
    pub fn new(base_url: &str, token: &str) -> Result<Self, Error> {
        Self::with_timeout(base_url, token, TIMEOUT)
    }

    fn with_timeout(base_url: &str, token: &str, timeout: Duration) -> Result<Self, Error> {
        Ok(Self {
            client: reqwest::Client::builder().timeout(timeout).build()?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            token: token.to_owned(),
        })
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.base_url))
            .bearer_auth(&self.token)
    }
}

/// Only a 2xx answer counts: a 3xx that was not followed is not a result.
async fn decode<T: DeserializeOwned>(response: Response) -> Result<T, CoreError> {
    if !response.status().is_success() {
        return Err(CoreError::Metadata);
    }
    response.json().await.map_err(|_| CoreError::Metadata)
}

fn summary(
    id: TmdbId,
    title: String,
    first_air_date: Option<&str>,
    poster_path: Option<String>,
    origin_country: Option<CountryCode>,
) -> ShowSummary {
    ShowSummary {
        id,
        title,
        first_air_date: first_air_date.and_then(AirDate::parse),
        poster_url: poster_path.map(|path| format!("{POSTER_BASE}{path}")),
        origin_country,
    }
}

fn movie_summary(
    id: TmdbId,
    title: String,
    release_date: Option<&str>,
    poster_path: Option<String>,
) -> MovieSummary {
    MovieSummary {
        id,
        title,
        release_date: release_date.and_then(AirDate::parse),
        poster_url: poster_path.map(|path| format!("{POSTER_BASE}{path}")),
    }
}

fn show_results(results: Vec<SearchResult>) -> impl Iterator<Item = ShowSummary> {
    results.into_iter().filter_map(|r| {
        Some(summary(
            TmdbId::new(r.id)?,
            r.name,
            r.first_air_date.as_deref(),
            r.poster_path,
            None,
        ))
    })
}

const DIGITAL: u8 = 4;
const PHYSICAL: u8 = 5;

/// The earliest date of a TMDB release type in any country. Unreadable dates are skipped.
fn earliest(countries: &[CountryReleases], kind: u8) -> Option<AirDate> {
    countries
        .iter()
        .flat_map(|country| &country.release_dates)
        .filter(|release| release.kind == kind)
        .filter_map(|release| release.release_date.get(..10).and_then(AirDate::parse))
        .min()
}

/// Whether a cast entry is a role, not the Person as themselves or in archive footage.
/// TMDB has no flag for it, so this reads the free-text `character`.
fn plays_a_role(character: &str) -> bool {
    let lower = character.to_lowercase();
    if lower.contains("archive footage") {
        return false;
    }
    !lower.split('/').any(|role| {
        let role = role.split(" - ").next().unwrap_or_default();
        let role = role.split('(').next().unwrap_or_default().trim();
        matches!(
            role,
            "self" | "himself" | "herself" | "themselves" | "themself"
        )
    })
}

/// Every Movie the Person acted in as a role or directed, each once, ascending; id 0 skipped.
/// Appearances as themselves or in archive footage are left out.
fn credited_movies(credits: &MovieCredits) -> Vec<TmdbId> {
    let acted = credits
        .cast
        .iter()
        .filter(|c| plays_a_role(c.character.as_deref().unwrap_or_default()))
        .map(|c| c.id);
    let directed = credits
        .crew
        .iter()
        .filter(|c| c.job == DIRECTOR)
        .map(|c| c.id);
    acted
        .chain(directed)
        .filter_map(TmdbId::new)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

impl Metadata for Tmdb {
    async fn search_shows(&self, query: &str) -> Result<Vec<ShowSummary>, CoreError> {
        let response = self
            .get("/3/search/tv")
            .query(&[("query", query)])
            .send()
            .await
            .map_err(|_| CoreError::Metadata)?;
        let page: SearchPage = decode(response).await?;
        Ok(show_results(page.results).collect())
    }

    async fn show(&self, id: TmdbId) -> Result<Option<Show>, CoreError> {
        let response = self
            .get(&format!("/3/tv/{}", id.get()))
            .send()
            .await
            .map_err(|_| CoreError::Metadata)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let details: ShowDetails = decode(response).await?;
        let mut episodes = Vec::new();
        for season in details.seasons {
            let response = self
                .get(&format!(
                    "/3/tv/{}/season/{}",
                    id.get(),
                    season.season_number
                ))
                .send()
                .await
                .map_err(|_| CoreError::Metadata)?;
            let season: SeasonDetails = decode(response).await?;
            episodes.extend(season.episodes.into_iter().map(|e| Episode {
                season: SeasonNumber::new(e.season_number),
                number: EpisodeNumber::new(e.episode_number),
                title: e.name,
                air_date: e.air_date.as_deref().and_then(AirDate::parse),
            }));
        }
        Ok(Some(Show {
            summary: summary(
                id,
                details.name,
                details.first_air_date.as_deref(),
                details.poster_path,
                details
                    .origin_country
                    .first()
                    .and_then(|code| CountryCode::parse(code)),
            ),
            episodes,
        }))
    }

    async fn search_movies(&self, query: &str) -> Result<Vec<MovieSummary>, CoreError> {
        let response = self
            .get("/3/search/movie")
            .query(&[("query", query)])
            .send()
            .await
            .map_err(|_| CoreError::Metadata)?;
        let page: MovieSearchPage = decode(response).await?;
        Ok(page
            .results
            .into_iter()
            .filter_map(|r| {
                Some(movie_summary(
                    TmdbId::new(r.id)?,
                    r.title,
                    r.release_date.as_deref(),
                    r.poster_path,
                ))
            })
            .collect())
    }

    async fn movie(&self, id: TmdbId) -> Result<Option<Movie>, CoreError> {
        let response = self
            .get(&format!("/3/movie/{}", id.get()))
            .query(&[("append_to_response", "release_dates")])
            .send()
            .await
            .map_err(|_| CoreError::Metadata)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let details: MovieDetails = decode(response).await?;
        let countries = &details.release_dates.results;
        Ok(Some(Movie {
            summary: movie_summary(
                id,
                details.title,
                details.release_date.as_deref(),
                details.poster_path,
            ),
            digital_release: earliest(countries, DIGITAL),
            physical_release: earliest(countries, PHYSICAL),
        }))
    }

    async fn search_people(&self, query: &str) -> Result<Vec<PersonSummary>, CoreError> {
        let response = self
            .get("/3/search/person")
            .query(&[("query", query)])
            .send()
            .await
            .map_err(|_| CoreError::Metadata)?;
        let page: PersonSearchPage = decode(response).await?;
        Ok(page
            .results
            .into_iter()
            .filter_map(|r| {
                Some(PersonSummary {
                    id: TmdbId::new(r.id)?,
                    name: r.name,
                    profile_url: r.profile_path.map(|path| format!("{PROFILE_BASE}{path}")),
                    known_for: r
                        .known_for
                        .into_iter()
                        .filter_map(|k| k.title.or(k.name))
                        .filter(|title| !title.is_empty())
                        .collect(),
                })
            })
            .collect())
    }

    async fn person(&self, id: TmdbId) -> Result<Option<Person>, CoreError> {
        let response = self
            .get(&format!("/3/person/{}", id.get()))
            .query(&[("append_to_response", "movie_credits")])
            .send()
            .await
            .map_err(|_| CoreError::Metadata)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let details: PersonDetails = decode(response).await?;
        Ok(Some(Person {
            id,
            name: details.name,
            profile_url: details
                .profile_path
                .map(|path| format!("{PROFILE_BASE}{path}")),
            movies: credited_movies(&details.movie_credits),
        }))
    }
}

impl TvdbLookup for Tmdb {
    async fn show_by_tvdb(&self, id: TvdbId) -> Result<Option<TmdbId>, CoreError> {
        let response = self
            .get(&format!("/3/find/{}", id.get()))
            .query(&[("external_source", "tvdb_id")])
            .send()
            .await
            .map_err(|_| CoreError::Metadata)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let found: FindResults = decode(response).await?;
        Ok(found.tv_results.into_iter().find_map(|t| TmdbId::new(t.id)))
    }
}

impl ShowsByYear for Tmdb {
    async fn shows_by_year(&self, title: &str, year: u16) -> Result<Vec<ShowSummary>, CoreError> {
        let mut shows = Vec::new();
        let mut number = 1_u32;
        loop {
            let response = self
                .get("/3/search/tv")
                .query(&[("query", title)])
                .query(&[("first_air_date_year", year)])
                .query(&[("page", number)])
                .send()
                .await
                .map_err(|_| CoreError::Metadata)?;
            let page: SearchPage = decode(response).await?;
            shows.extend(show_results(page.results));
            if number >= page.total_pages {
                return Ok(shows);
            }
            number += 1;
        }
    }
}

#[derive(Deserialize)]
struct FindResults {
    #[serde(default)]
    tv_results: Vec<FindTv>,
}

#[derive(Deserialize)]
struct FindTv {
    id: u32,
}

#[derive(Deserialize)]
struct PersonSearchPage {
    results: Vec<PersonSearchResult>,
}

#[derive(Deserialize)]
struct PersonSearchResult {
    id: u32,
    name: String,
    profile_path: Option<String>,
    #[serde(default)]
    known_for: Vec<KnownFor>,
}

#[derive(Deserialize)]
struct KnownFor {
    title: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct PersonDetails {
    name: String,
    profile_path: Option<String>,
    movie_credits: MovieCredits,
}

#[derive(Deserialize)]
struct MovieCredits {
    #[serde(default)]
    cast: Vec<CastCredit>,
    #[serde(default)]
    crew: Vec<CrewCredit>,
}

#[derive(Deserialize)]
struct CastCredit {
    id: u32,
    character: Option<String>,
}

#[derive(Deserialize)]
struct CrewCredit {
    id: u32,
    job: String,
}

#[derive(Deserialize)]
struct MovieSearchPage {
    results: Vec<MovieSearchResult>,
}

#[derive(Deserialize)]
struct MovieSearchResult {
    id: u32,
    title: String,
    release_date: Option<String>,
    poster_path: Option<String>,
}

#[derive(Deserialize)]
struct MovieDetails {
    title: String,
    release_date: Option<String>,
    poster_path: Option<String>,
    #[serde(default)]
    release_dates: ReleaseDates,
}

#[derive(Default, Deserialize)]
struct ReleaseDates {
    results: Vec<CountryReleases>,
}

#[derive(Deserialize)]
struct CountryReleases {
    release_dates: Vec<Release>,
}

#[derive(Deserialize)]
struct Release {
    #[serde(rename = "type")]
    kind: u8,
    release_date: String,
}

#[derive(Deserialize)]
struct SearchPage {
    results: Vec<SearchResult>,
    #[serde(default)]
    total_pages: u32,
}

#[derive(Deserialize)]
struct SearchResult {
    id: u32,
    name: String,
    first_air_date: Option<String>,
    poster_path: Option<String>,
}

#[derive(Deserialize)]
struct ShowDetails {
    name: String,
    first_air_date: Option<String>,
    poster_path: Option<String>,
    #[serde(default)]
    origin_country: Vec<String>,
    seasons: Vec<SeasonRef>,
}

#[derive(Deserialize)]
struct SeasonRef {
    season_number: u16,
}

#[derive(Deserialize)]
struct SeasonDetails {
    episodes: Vec<EpisodeDetails>,
}

#[derive(Deserialize)]
struct EpisodeDetails {
    season_number: u16,
    episode_number: u16,
    name: String,
    air_date: Option<String>,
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

    const TOKEN: &str = "test-token-not-a-real-one";
    const STEP: Duration = Duration::from_secs(5);

    type Route = (&'static str, u16, &'static str);

    struct Stub {
        base_url: String,
        requests: Arc<Mutex<Vec<String>>>,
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

    fn has_bearer(head: &str) -> bool {
        head.lines().skip(1).any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("authorization")
                    && value.trim() == format!("Bearer {TOKEN}")
            })
        })
    }

    async fn serve(listener: TcpListener, routes: Vec<Route>, requests: Arc<Mutex<Vec<String>>>) {
        for _ in 0..routes.len() {
            let (mut stream, _) = within(listener.accept()).await.expect("accept");
            let head = read_head(&mut stream).await;
            let target = head
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .expect("request target")
                .to_owned();
            let path = target.split('?').next().unwrap_or_default();
            let (status, body) = if has_bearer(&head) {
                let find = |wanted: &str| routes.iter().find(|(route, _, _)| *route == wanted);
                find(&target)
                    .or_else(|| find(path))
                    .map_or((404, "{}"), |&(_, status, body)| (status, body))
            } else {
                (401, "{}")
            };
            requests.lock().expect("lock").push(target);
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
        fn tmdb(&self) -> Tmdb {
            Tmdb::new(&self.base_url, TOKEN).expect("client")
        }

        async fn finish(self) -> Vec<String> {
            within(self.task).await.expect("stub task");
            self.requests.lock().expect("lock").clone()
        }
    }

    fn id(id: u32) -> TmdbId {
        TmdbId::new(id).expect("id")
    }

    fn date(text: &str) -> AirDate {
        AirDate::parse(text).expect("date")
    }

    fn tvdb(id: u32) -> TvdbId {
        TvdbId::new(id).expect("tvdb id")
    }

    #[tokio::test]
    async fn tvdb_id_finds_the_first_tv_show() {
        let stub = stub(vec![(
            "/3/find/121361",
            200,
            r#"{"movie_results":[{"id":550}],"tv_results":[{"id":0},{"id":1399},{"id":7}]}"#,
        )])
        .await;
        let found = within(stub.tmdb().show_by_tvdb(tvdb(121_361)))
            .await
            .expect("find");
        assert_eq!(found, Some(id(1399)));
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].contains(TOKEN));
        let url = Url::parse(&format!("http://stub{}", requests[0])).expect("url");
        assert_eq!(url.path(), "/3/find/121361");
        let pairs: Vec<_> = url.query_pairs().into_owned().collect();
        assert_eq!(
            pairs,
            [("external_source".to_owned(), "tvdb_id".to_owned())]
        );
    }

    #[tokio::test]
    async fn tvdb_id_without_a_tv_show_is_none() {
        let rows: [(&str, u16, &str); 4] = [
            ("empty list", 200, r#"{"tv_results":[]}"#),
            ("missing key", 200, r#"{"movie_results":[{"id":550}]}"#),
            ("only id zero", 200, r#"{"tv_results":[{"id":0}]}"#),
            ("404", 404, r#"{"success":false}"#),
        ];
        for (name, status, body) in rows {
            let stub = stub(vec![("/3/find/121361", status, body)]).await;
            let found = within(stub.tmdb().show_by_tvdb(tvdb(121_361))).await;
            assert!(matches!(found, Ok(None)), "{name}");
            stub.finish().await;
        }
    }

    #[tokio::test]
    async fn failed_find_is_metadata_error() {
        let rows: [(&str, u16, &str); 5] = [
            ("500", 500, r#"{"tv_results":[{"id":1399}]}"#),
            ("429", 429, r#"{"tv_results":[{"id":1399}]}"#),
            ("300", 300, r#"{"tv_results":[{"id":1399}]}"#),
            ("body is not JSON", 200, "not json"),
            ("tv_results is not a list", 200, r#"{"tv_results":{}}"#),
        ];
        for (name, status, body) in rows {
            let stub = stub(vec![("/3/find/121361", status, body)]).await;
            let found = within(stub.tmdb().show_by_tvdb(tvdb(121_361))).await;
            assert!(matches!(found, Err(CoreError::Metadata)), "{name}");
            stub.finish().await;
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        drop(listener);
        let tmdb = Tmdb::new(&base_url, TOKEN).expect("client");
        assert!(matches!(
            within(tmdb.show_by_tvdb(tvdb(121_361))).await,
            Err(CoreError::Metadata)
        ));
    }

    #[tokio::test]
    async fn search_maps_results_and_skips_id_zero() {
        let input = "breaking bad&x=1";
        let stub = stub(vec![(
            "/3/search/tv",
            200,
            r#"{"results":[
                {"id":1,"name":"One","first_air_date":"2008-01-20","poster_path":"/a.jpg"},
                {"id":0,"name":"Zero","first_air_date":null,"poster_path":null},
                {"id":2,"name":"Two","first_air_date":"","poster_path":null}]}"#,
        )])
        .await;
        let found = within(stub.tmdb().search_shows(input))
            .await
            .expect("search");
        assert_eq!(
            found,
            [
                ShowSummary {
                    id: id(1),
                    title: "One".to_owned(),
                    first_air_date: Some(date("2008-01-20")),
                    poster_url: Some("https://image.tmdb.org/t/p/w342/a.jpg".to_owned()),
                    origin_country: None,
                },
                ShowSummary {
                    id: id(2),
                    title: "Two".to_owned(),
                    first_air_date: None,
                    poster_url: None,
                    origin_country: None,
                },
            ]
        );
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 1);
        let url = Url::parse(&format!("http://stub{}", requests[0])).expect("url");
        assert_eq!(url.path(), "/3/search/tv");
        let pairs: Vec<_> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs, [("query".to_owned(), input.to_owned())]);
    }

    fn query(target: &str) -> Vec<(String, String)> {
        let url = Url::parse(&format!("http://stub{target}")).expect("url");
        url.query_pairs().into_owned().collect()
    }

    fn by_year(title: &str, page: u32) -> [(String, String); 3] {
        [
            ("query", title.to_owned()),
            ("first_air_date_year", "1990".to_owned()),
            ("page", page.to_string()),
        ]
        .map(|(name, value)| (name.to_owned(), value))
    }

    fn page(number: u32) -> &'static str {
        format!("/3/search/tv?query=law+%26+order&first_air_date_year=1990&page={number}").leak()
    }

    #[tokio::test]
    async fn shows_by_year_reads_every_page() {
        let other = r#"{"results":[{"id":1,"name":"Other"}],"total_pages":7}"#;
        let mut routes: Vec<Route> = (1..7).map(|n| (page(n), 200, other)).collect();
        routes[0].2 = r#"{"results":[{"id":1,"name":"Other"}],"total_pages":6}"#;
        let last = r#"{"results":[{"id":549,"name":"Law & Order"}],"total_pages":7}"#;
        routes.push((page(7), 200, last));
        let stub = stub(routes).await;
        let found = within(stub.tmdb().shows_by_year("law & order", 1990))
            .await
            .expect("search");
        assert_eq!(found.last().map(|show| show.id), Some(id(549)));
        assert_eq!(found.len(), 7);
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 7);
        for (number, request) in (1..).zip(&requests) {
            assert_eq!(query(request), by_year("law & order", number));
            assert!(!request.contains(TOKEN));
        }
    }

    #[tokio::test]
    async fn shows_by_year_maps_a_single_page_as_a_title_search() {
        let results = concat!(
            r#"{"results":[{"id":0,"name":"Zero"},{"id":2,"name":"Two","#,
            r#""first_air_date":"1990-09-13","poster_path":"/a.jpg"}]"#
        );
        for (row, total) in [("one page", r#","total_pages":1"#), ("no total", "")] {
            let body = format!("{results}{total}}}").leak();
            let stub = stub(vec![("/3/search/tv", 200, body)]).await;
            let found = within(stub.tmdb().shows_by_year("two", 1990)).await;
            let requests = stub.finish().await;
            assert_eq!(query(&requests[0]), by_year("two", 1), "{row}");
            assert_eq!(
                found.expect(row),
                [ShowSummary {
                    id: id(2),
                    title: "Two".to_owned(),
                    first_air_date: Some(date("1990-09-13")),
                    poster_url: Some("https://image.tmdb.org/t/p/w342/a.jpg".to_owned()),
                    origin_country: None,
                }],
                "{row}"
            );
        }
    }

    #[tokio::test]
    async fn a_failed_page_fails_the_search_by_year() {
        let rows = [("500", 500, r#"{"results":[]}"#), ("not JSON", 200, "no")];
        for (row, status, body) in rows {
            let first = r#"{"results":[{"id":1,"name":"One"}],"total_pages":2}"#;
            let stub = stub(vec![(page(1), 200, first), (page(2), status, body)]).await;
            let found = within(stub.tmdb().shows_by_year("law & order", 1990)).await;
            assert!(matches!(found, Err(CoreError::Metadata)), "{row}");
            stub.finish().await;
        }
    }

    #[tokio::test]
    async fn show_fetches_every_listed_season() {
        let stub = stub(vec![
            (
                "/3/tv/7",
                200,
                r#"{"id":99,"name":"Seven","first_air_date":"2020-05-01","poster_path":"/p.png",
                    "seasons":[{"season_number":0},{"season_number":1}]}"#,
            ),
            (
                "/3/tv/7/season/0",
                200,
                r#"{"episodes":[{"season_number":0,"episode_number":1,"name":"Special","air_date":null}]}"#,
            ),
            (
                "/3/tv/7/season/1",
                200,
                r#"{"episodes":[
                    {"season_number":1,"episode_number":1,"name":"Pilot","air_date":"2020-05-01"},
                    {"season_number":1,"episode_number":2,"name":"Two","air_date":"garbage"}]}"#,
            ),
        ])
        .await;
        let show = within(stub.tmdb().show(id(7)))
            .await
            .expect("show")
            .expect("some");
        assert_eq!(
            show.summary,
            ShowSummary {
                id: id(7),
                title: "Seven".to_owned(),
                first_air_date: Some(date("2020-05-01")),
                poster_url: Some("https://image.tmdb.org/t/p/w342/p.png".to_owned()),
                origin_country: None,
            }
        );
        let episode = |season, number, title: &str, air_date| Episode {
            season: SeasonNumber::new(season),
            number: EpisodeNumber::new(number),
            title: title.to_owned(),
            air_date,
        };
        assert_eq!(
            show.episodes,
            [
                episode(0, 1, "Special", None),
                episode(1, 1, "Pilot", Some(date("2020-05-01"))),
                episode(1, 2, "Two", None),
            ]
        );
        assert_eq!(
            stub.finish().await,
            ["/3/tv/7", "/3/tv/7/season/0", "/3/tv/7/season/1"]
        );
    }

    #[tokio::test]
    async fn show_details_carry_the_origin_country() {
        for (body, expected) in [
            (
                r#"{"name":"S","origin_country":["US","CA"],"seasons":[]}"#,
                Some("us"),
            ),
            (r#"{"name":"S","origin_country":[],"seasons":[]}"#, None),
            (r#"{"name":"S","seasons":[]}"#, None),
        ] {
            let stub = stub(vec![("/3/tv/7", 200, body)]).await;
            let show = within(stub.tmdb().show(id(7)))
                .await
                .expect("show")
                .expect("some");
            let code = show.summary.origin_country;
            assert_eq!(code.as_ref().map(CountryCode::as_str), expected, "{body}");
        }
    }

    #[tokio::test]
    async fn unknown_show_is_none() {
        let stub = stub(vec![("/3/tv/9", 404, r#"{"success":false}"#)]).await;
        assert!(
            within(stub.tmdb().show(id(9)))
                .await
                .expect("show")
                .is_none()
        );
        stub.finish().await;
    }

    enum Call {
        Search,
        Show,
    }

    const SHOW_BODY: &str = r#"{"name":"Five","first_air_date":null,"poster_path":null,"seasons":[{"season_number":1}]}"#;

    #[tokio::test]
    async fn failures_are_metadata_errors() {
        let rows: [(&str, Call, Vec<Route>); 6] = [
            (
                "search 500",
                Call::Search,
                vec![("/3/search/tv", 500, r#"{"results":[]}"#)],
            ),
            (
                "search body is not JSON",
                Call::Search,
                vec![("/3/search/tv", 200, "not json")],
            ),
            (
                "show 500",
                Call::Show,
                vec![(
                    "/3/tv/5",
                    500,
                    r#"{"name":"Five","first_air_date":null,"poster_path":null,"seasons":[]}"#,
                )],
            ),
            (
                "show body without seasons",
                Call::Show,
                vec![("/3/tv/5", 200, r#"{"name":"Five"}"#)],
            ),
            (
                "season 404",
                Call::Show,
                vec![
                    ("/3/tv/5", 200, SHOW_BODY),
                    ("/3/tv/5/season/1", 404, r#"{"episodes":[]}"#),
                ],
            ),
            (
                "season 300",
                Call::Show,
                vec![
                    ("/3/tv/5", 200, SHOW_BODY),
                    ("/3/tv/5/season/1", 300, r#"{"episodes":[]}"#),
                ],
            ),
        ];
        for (name, call, routes) in rows {
            let stub = stub(routes).await;
            let tmdb = stub.tmdb();
            let failed = match call {
                Call::Search => matches!(
                    within(tmdb.search_shows("x")).await,
                    Err(CoreError::Metadata)
                ),
                Call::Show => matches!(within(tmdb.show(id(5))).await, Err(CoreError::Metadata)),
            };
            assert!(failed, "{name}");
            stub.finish().await;
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        drop(listener);
        let tmdb = Tmdb::new(&base_url, TOKEN).expect("client");
        assert!(matches!(
            within(tmdb.search_shows("x")).await,
            Err(CoreError::Metadata)
        ));
    }

    #[tokio::test]
    async fn token_is_sent_only_as_a_bearer_header() {
        let stub = stub(vec![("/3/search/tv", 200, r#"{"results":[]}"#)]).await;
        within(stub.tmdb().search_shows("x")).await.expect("search");
        for request in stub.finish().await {
            assert!(!request.contains(TOKEN), "{request}");
        }
    }

    #[test]
    fn debug_output_hides_the_token() {
        let tmdb = Tmdb::new("http://127.0.0.1:1", TOKEN).expect("client");
        assert!(!format!("{tmdb:?}").contains(TOKEN));
    }

    #[tokio::test]
    async fn hung_tmdb_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let hold = tokio::spawn(async move {
            let _held = listener.accept().await;
            tokio::time::sleep(STEP).await;
        });
        let tmdb =
            Tmdb::with_timeout(&base_url, TOKEN, Duration::from_millis(200)).expect("client");
        assert!(matches!(
            within(tmdb.search_shows("x")).await,
            Err(CoreError::Metadata)
        ));
        hold.abort();
    }

    #[tokio::test]
    async fn movie_search_maps_results_and_skips_id_zero() {
        let input = "dune&x=1";
        let stub = stub(vec![(
            "/3/search/movie",
            200,
            r#"{"results":[
                {"id":1,"title":"One","release_date":"2021-10-22","poster_path":"/a.jpg"},
                {"id":0,"title":"Zero","release_date":null,"poster_path":null},
                {"id":2,"title":"Two","release_date":"","poster_path":null}]}"#,
        )])
        .await;
        let found = within(stub.tmdb().search_movies(input))
            .await
            .expect("search");
        assert_eq!(
            found,
            [
                MovieSummary {
                    id: id(1),
                    title: "One".to_owned(),
                    release_date: Some(date("2021-10-22")),
                    poster_url: Some("https://image.tmdb.org/t/p/w342/a.jpg".to_owned()),
                },
                MovieSummary {
                    id: id(2),
                    title: "Two".to_owned(),
                    release_date: None,
                    poster_url: None,
                },
            ]
        );
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 1);
        let url = Url::parse(&format!("http://stub{}", requests[0])).expect("url");
        assert_eq!(url.path(), "/3/search/movie");
        let pairs: Vec<_> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs, [("query".to_owned(), input.to_owned())]);
    }

    async fn movie_with(body: &'static str) -> Movie {
        let stub = stub(vec![("/3/movie/7", 200, body)]).await;
        within(stub.tmdb().movie(id(7)))
            .await
            .expect("movie")
            .expect("some")
    }

    #[tokio::test]
    async fn digital_and_physical_dates_are_each_the_earliest_of_their_type_in_any_country() {
        let movie = movie_with(
            r#"{"title":"M","release_dates":{"results":[
                {"iso_3166_1":"US","release_dates":[
                    {"type":3,"release_date":"2021-01-01T00:00:00.000Z"},
                    {"type":4,"release_date":"2021-06-01T00:00:00.000Z"},
                    {"type":5,"release_date":"2021-07-01T00:00:00.000Z"}]},
                {"iso_3166_1":"FR","release_dates":[
                    {"type":4,"release_date":"2021-04-01T00:00:00.000Z"}]},
                {"iso_3166_1":"GB","release_dates":[
                    {"type":5,"release_date":"2021-05-01T00:00:00.000Z"}]}]}}"#,
        )
        .await;
        assert_eq!(movie.digital_release, Some(date("2021-04-01")));
        assert_eq!(movie.physical_release, Some(date("2021-05-01")));
    }

    #[tokio::test]
    async fn movie_with_only_theatrical_dates_has_no_digital_or_physical_date() {
        for body in [
            r#"{"title":"M","release_date":"2020-01-01","release_dates":{"results":[
                {"iso_3166_1":"US","release_dates":[
                    {"type":1,"release_date":"2020-01-01T00:00:00.000Z"},
                    {"type":2,"release_date":"2020-01-02T00:00:00.000Z"},
                    {"type":3,"release_date":"2020-01-03T00:00:00.000Z"}]}]}}"#,
            r#"{"title":"M","release_date":"2020-01-01"}"#,
        ] {
            let movie = movie_with(body).await;
            assert_eq!(movie.digital_release, None, "{body}");
            assert_eq!(movie.physical_release, None, "{body}");
            assert_eq!(movie.summary.release_date, Some(date("2020-01-01")));
        }
    }

    #[tokio::test]
    async fn unreadable_release_date_is_skipped() {
        let movie = movie_with(
            r#"{"title":"M","release_dates":{"results":[{"iso_3166_1":"US","release_dates":[
                {"type":4,"release_date":"soon"},
                {"type":5,"release_date":"2021-07-01T00:00:00.000Z"}]}]}}"#,
        )
        .await;
        assert_eq!(movie.digital_release, None);
        assert_eq!(movie.physical_release, Some(date("2021-07-01")));
    }

    #[tokio::test]
    async fn movie_details_ask_for_release_dates() {
        let stub = stub(vec![("/3/movie/7", 200, r#"{"title":"M"}"#)]).await;
        within(stub.tmdb().movie(id(7))).await.expect("movie");
        let requests = stub.finish().await;
        let url = Url::parse(&format!("http://stub{}", requests[0])).expect("url");
        let pairs: Vec<_> = url.query_pairs().into_owned().collect();
        assert_eq!(
            pairs,
            [("append_to_response".to_owned(), "release_dates".to_owned())]
        );
    }

    #[tokio::test]
    async fn unknown_movie_is_none() {
        let stub = stub(vec![("/3/movie/9", 404, r#"{"success":false}"#)]).await;
        assert!(
            within(stub.tmdb().movie(id(9)))
                .await
                .expect("movie")
                .is_none()
        );
        stub.finish().await;
    }

    #[tokio::test]
    async fn movie_failures_are_metadata_errors() {
        let rows: [(&str, bool, Route); 4] = [
            (
                "search 500",
                true,
                ("/3/search/movie", 500, r#"{"results":[]}"#),
            ),
            (
                "search body is not JSON",
                true,
                ("/3/search/movie", 200, "not json"),
            ),
            (
                "details 500",
                false,
                ("/3/movie/5", 500, r#"{"title":"M"}"#),
            ),
            (
                "details body is not JSON",
                false,
                ("/3/movie/5", 200, "not json"),
            ),
        ];
        for (name, search, route) in rows {
            let stub = stub(vec![route]).await;
            let tmdb = stub.tmdb();
            let failed = if search {
                matches!(
                    within(tmdb.search_movies("x")).await,
                    Err(CoreError::Metadata)
                )
            } else {
                matches!(within(tmdb.movie(id(5))).await, Err(CoreError::Metadata))
            };
            assert!(failed, "{name}");
            stub.finish().await;
        }
    }

    const PROFILE: &str = "https://image.tmdb.org/t/p/w185";

    #[tokio::test]
    async fn people_search_maps_name_profile_and_known_for_and_skips_id_zero() {
        let input = "tarantino&x=1";
        let stub = stub(vec![(
            "/3/search/person",
            200,
            r#"{"results":[
                {"id":138,"name":"Quentin Tarantino","profile_path":"/q.jpg","known_for":[
                    {"media_type":"movie","title":"Pulp Fiction"},
                    {"media_type":"tv","name":"ER"},
                    {"media_type":"movie"},
                    {"media_type":"movie","title":""}]},
                {"id":0,"name":"Zero","profile_path":null,"known_for":[]},
                {"id":2,"name":"Bare","profile_path":null}]}"#,
        )])
        .await;
        let found = within(stub.tmdb().search_people(input))
            .await
            .expect("search");
        assert_eq!(
            found,
            [
                PersonSummary {
                    id: id(138),
                    name: "Quentin Tarantino".to_owned(),
                    profile_url: Some(format!("{PROFILE}/q.jpg")),
                    known_for: vec!["Pulp Fiction".to_owned(), "ER".to_owned()],
                },
                PersonSummary {
                    id: id(2),
                    name: "Bare".to_owned(),
                    profile_url: None,
                    known_for: Vec::new(),
                },
            ]
        );
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 1);
        let url = Url::parse(&format!("http://stub{}", requests[0])).expect("url");
        assert_eq!(url.path(), "/3/search/person");
        let pairs: Vec<_> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs, [("query".to_owned(), input.to_owned())]);
    }

    #[tokio::test]
    async fn person_credits_are_cast_and_directing_crew_each_once() {
        let stub = stub(vec![(
            "/3/person/21",
            200,
            r#"{"id":99,"name":"Stub Director","profile_path":"/p.jpg","movie_credits":{
                "cast":[{"id":12,"title":"B"},{"id":11,"title":"A"}],
                "crew":[{"id":12,"job":"Director"},{"id":13,"job":"Director"},
                    {"id":14,"job":"Producer"},{"id":0,"job":"Director"},
                    {"id":15,"job":"Second Unit Director"}]}}"#,
        )])
        .await;
        let person = within(stub.tmdb().person(id(21)))
            .await
            .expect("person")
            .expect("some");
        assert_eq!(
            person,
            Person {
                id: id(21),
                name: "Stub Director".to_owned(),
                profile_url: Some(format!("{PROFILE}/p.jpg")),
                movies: vec![id(11), id(12), id(13)],
            }
        );
        stub.finish().await;
    }

    async fn credited_ids(body: &'static str) -> Vec<TmdbId> {
        let stub = stub(vec![("/3/person/21", 200, body)]).await;
        let person = within(stub.tmdb().person(id(21)))
            .await
            .expect("person")
            .expect("some");
        stub.finish().await;
        person.movies
    }

    #[tokio::test]
    async fn person_credits_leave_out_self_and_archive_footage_appearances() {
        let movies = credited_ids(
            r#"{"name":"X","profile_path":null,"movie_credits":{"cast":[
                {"id":101,"character":"Self"},
                {"id":102,"character":"Himself"},
                {"id":103,"character":"Herself"},
                {"id":104,"character":"himself"},
                {"id":105,"character":"Self (archive footage)"},
                {"id":106,"character":"Marty McFly (archive footage)"},
                {"id":107,"character":"Self - Guest"},
                {"id":108,"character":"Narrator / Himself"},
                {"id":109,"character":"Herself (voice)"},
                {"id":120,"character":"Themselves"},
                {"id":121,"character":"themself"},
                {"id":122,"character":"THEMSELVES - Host"},
                {"id":123,"character":"Themself (voice)"},
                {"id":124,"character":"Narrator / Themselves"},
                {"id":125,"character":"Themselves (archive footage)"},
                {"id":199,"character":"Marty McFly"}],"crew":[]}}"#,
        )
        .await;
        assert_eq!(movies, [id(199)]);
    }

    #[tokio::test]
    async fn person_credits_keep_roles_that_only_look_like_self() {
        let movies = credited_ids(
            r#"{"name":"X","profile_path":null,"movie_credits":{"cast":[
                {"id":110,"character":"Selfie"},
                {"id":111,"character":"Self-Made Man"},
                {"id":112,"character":"Hero Boy / Father"},
                {"id":113,"character":""},
                {"id":114},
                {"id":115,"character":"Archive Keeper"},
                {"id":116,"character":null},
                {"id":130,"character":"Themselves Alone"},
                {"id":131,"character":"Themselfie"}],"crew":[]}}"#,
        )
        .await;
        assert_eq!(
            movies,
            [
                id(110),
                id(111),
                id(112),
                id(113),
                id(114),
                id(115),
                id(116),
                id(130),
                id(131)
            ]
        );
    }

    #[tokio::test]
    async fn person_credits_keep_a_directed_movie_whose_cast_entry_is_left_out() {
        let movies = credited_ids(
            r#"{"name":"X","profile_path":null,"movie_credits":{
                "cast":[{"id":120,"character":"Self (archive footage)"}],
                "crew":[{"id":120,"job":"Director"}]}}"#,
        )
        .await;
        assert_eq!(movies, [id(120)]);
    }

    #[tokio::test]
    async fn person_details_ask_for_movie_credits() {
        let stub = stub(vec![(
            "/3/person/21",
            200,
            r#"{"name":"X","profile_path":null,"movie_credits":{"cast":[],"crew":[]}}"#,
        )])
        .await;
        let person = within(stub.tmdb().person(id(21)))
            .await
            .expect("person")
            .expect("some");
        assert_eq!(person.movies, []);
        let requests = stub.finish().await;
        assert_eq!(requests.len(), 1);
        let url = Url::parse(&format!("http://stub{}", requests[0])).expect("url");
        assert_eq!(url.path(), "/3/person/21");
        let pairs: Vec<_> = url.query_pairs().into_owned().collect();
        assert_eq!(
            pairs,
            [("append_to_response".to_owned(), "movie_credits".to_owned())]
        );
    }

    #[tokio::test]
    async fn unknown_person_is_none() {
        let stub = stub(vec![("/3/person/21", 404, "{}")]).await;
        assert!(
            within(stub.tmdb().person(id(21)))
                .await
                .expect("person")
                .is_none()
        );
        stub.finish().await;
    }

    #[tokio::test]
    async fn person_failures_are_metadata_errors() {
        enum PeopleCall {
            Search,
            Person,
        }
        let valid = r#"{"name":"X","profile_path":null,"movie_credits":{"cast":[],"crew":[]}}"#;
        let rows: [(&str, PeopleCall, Route); 5] = [
            (
                "search 500",
                PeopleCall::Search,
                ("/3/search/person", 500, r#"{"results":[]}"#),
            ),
            (
                "search body is not JSON",
                PeopleCall::Search,
                ("/3/search/person", 200, "not json"),
            ),
            (
                "person 500",
                PeopleCall::Person,
                ("/3/person/21", 500, valid),
            ),
            (
                "person body without movie credits",
                PeopleCall::Person,
                ("/3/person/21", 200, r#"{"name":"X","profile_path":null}"#),
            ),
            (
                "person 300",
                PeopleCall::Person,
                ("/3/person/21", 300, valid),
            ),
        ];
        for (name, call, route) in rows {
            let stub = stub(vec![route]).await;
            let tmdb = stub.tmdb();
            let failed = match call {
                PeopleCall::Search => matches!(
                    within(tmdb.search_people("x")).await,
                    Err(CoreError::Metadata)
                ),
                PeopleCall::Person => {
                    matches!(within(tmdb.person(id(21))).await, Err(CoreError::Metadata))
                }
            };
            assert!(failed, "{name}");
            stub.finish().await;
        }
    }
}
