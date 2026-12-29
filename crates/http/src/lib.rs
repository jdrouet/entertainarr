//! HTTP adapter: JSON sign-in, Users and Subscriptions API, the session gate, the assistant endpoint and the static web UI.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

mod mcp;

use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post, put};
use axum::{Extension, Json, Router};
use entertainarr_core::{
    AccessToken, AccessTokenId, AccessTokenStore, AccessTokens, AirDate, AlbumState, AnswerOutcome,
    Answers, ArtistStore, ArtistSummary, Artists, Auth, ConfirmFolder, Download, Downloads,
    EpisodeNumber, EpisodeStatus, EpisodeView, Error, FileIssue, FolderOutcome, Indexer,
    LibraryScan, LibraryScanStore, LidarrMigration, LidarrMigrationReport, LidarrMigrationStore,
    LidarrSource, ListedFile, Metadata, MigrationRequest, MovieStatus, MovieStore, MovieSummary,
    MovieView, MovieWatching, Movies, MusicBrainzId, MusicMetadata, NotMigrated, Pause,
    PersonStore, PersonSummary, Principal, RadarrMigration, RadarrMigrationReport,
    RadarrMigrationStore, RadarrSource, SESSION_TTL_SECS, ScanRefusal, ScannedFolder, SeasonNumber,
    SessionStore, ShowFolders, ShowStore, ShowSummary, ShowsByYear, SonarrMigration,
    SonarrMigrationReport, SonarrMigrationStore, SonarrSource, Subscribed, Subscriptions,
    Suggestion, TmdbId, ToCheck, TorrentClient, TvdbLookup, User, UserId, UserStore,
    WantedEpisodes, WatchedStore, Watching,
};
use serde::{Deserialize, Serialize};
use tower_http::services::{ServeDir, ServeFile};

const COOKIE_NAME: &str = "entertainarr_session";

#[derive(Deserialize)]
struct Credentials {
    username: String,
    password: String,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
}

#[derive(Serialize)]
struct UserBody {
    id: i64,
    username: String,
}

impl From<&User> for UserBody {
    fn from(user: &User) -> Self {
        Self {
            id: user.id.get(),
            username: user.username.as_str().to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct TokenForm {
    name: String,
}

#[derive(Serialize)]
struct AccessTokenBody {
    id: i64,
    name: String,
    created_at: i64,
}

impl From<&AccessToken> for AccessTokenBody {
    fn from(token: &AccessToken) -> Self {
        Self {
            id: token.id.get(),
            name: token.name.as_str().to_owned(),
            created_at: token.created_at,
        }
    }
}

#[derive(Serialize)]
struct CreatedAccessTokenBody<'a> {
    id: i64,
    name: &'a str,
    created_at: i64,
    token: &'a str,
}

#[derive(Deserialize)]
struct MigrationForm {
    url: String,
    api_key: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
}

#[derive(Serialize)]
struct SonarrMigrationBody {
    migrated: usize,
    not_migrated: Vec<NotMigratedBody>,
    unmatched: Vec<UnmatchedBody>,
}

#[derive(Serialize)]
struct RadarrMigrationBody {
    migrated: usize,
    not_migrated: Vec<NotMigratedBody>,
}

#[derive(Serialize)]
struct LidarrMigrationBody {
    migrated: usize,
    not_migrated: Vec<NotMigratedBody>,
    unmatched: Vec<UnmatchedAlbumsBody>,
}

#[derive(Serialize)]
struct UnmatchedAlbumsBody {
    title: String,
    albums: Vec<String>,
}

#[derive(Serialize)]
struct NotMigratedBody {
    title: String,
    reason: &'static str,
}

#[derive(Serialize)]
struct UnmatchedBody {
    title: String,
    episodes: Vec<EpisodeNumberBody>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EpisodeNumberBody {
    season: u16,
    number: u16,
}

impl From<(SeasonNumber, EpisodeNumber)> for EpisodeNumberBody {
    fn from((season, number): (SeasonNumber, EpisodeNumber)) -> Self {
        Self {
            season: season.get(),
            number: number.get(),
        }
    }
}

impl From<EpisodeNumberBody> for (SeasonNumber, EpisodeNumber) {
    fn from(body: EpisodeNumberBody) -> Self {
        (
            SeasonNumber::new(body.season),
            EpisodeNumber::new(body.number),
        )
    }
}

impl From<SonarrMigrationReport> for SonarrMigrationBody {
    fn from(report: SonarrMigrationReport) -> Self {
        Self {
            migrated: report.migrated,
            not_migrated: not_migrated_bodies(report.not_migrated),
            unmatched: report
                .unmatched
                .into_iter()
                .map(|(title, numbers)| UnmatchedBody {
                    title,
                    episodes: numbers.into_iter().map(EpisodeNumberBody::from).collect(),
                })
                .collect(),
        }
    }
}

impl From<RadarrMigrationReport> for RadarrMigrationBody {
    fn from(report: RadarrMigrationReport) -> Self {
        Self {
            migrated: report.migrated,
            not_migrated: not_migrated_bodies(report.not_migrated),
        }
    }
}

impl From<LidarrMigrationReport> for LidarrMigrationBody {
    fn from(report: LidarrMigrationReport) -> Self {
        Self {
            migrated: report.migrated,
            not_migrated: not_migrated_bodies(report.not_migrated),
            unmatched: report
                .unmatched
                .into_iter()
                .map(|(title, albums)| UnmatchedAlbumsBody { title, albums })
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct ScanBody {
    folders: Vec<ScannedFolderBody>,
}

#[derive(Serialize)]
struct ScannedFolderBody {
    folder: String,
    files: Option<usize>,
    #[serde(rename = "match")]
    matched: Option<MatchBody>,
    to_check: Option<ToCheckBody>,
}

#[derive(Serialize)]
struct MatchBody {
    show: ShowBody,
    new_episodes_only: Option<bool>,
    episodes_to_add: usize,
    listed: Vec<ListedFileBody>,
    suggested: Vec<SuggestionBody>,
    answers: Option<AnswersBody>,
}

#[derive(Serialize)]
struct AnswersBody {
    accepted: AnswerOutcomeBody,
    rejected: AnswerOutcomeBody,
}

#[derive(Serialize)]
struct AnswerOutcomeBody {
    episodes_to_add: usize,
    listed: Vec<ListedFileBody>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SuggestionBody {
    path: String,
    number: EpisodeNumberBody,
    on_tmdb: bool,
    suggested: EpisodeNumberBody,
}

#[derive(Serialize)]
struct ListedFileBody {
    path: String,
    reason: &'static str,
    episodes: Vec<EpisodeNumberBody>,
    more: usize,
}

#[derive(Serialize)]
struct ToCheckBody {
    reason: &'static str,
}

fn is_new_episodes_only(wanted: WantedEpisodes) -> bool {
    match wanted {
        WantedEpisodes::Everything => false,
        WantedEpisodes::AiringFrom(_) => true,
    }
}

/// Names a scanned folder, the suggestions the page showed and the answer to them, which applies only
/// to a suggestion found again: no Episode is taken from the request. Any other field is refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmForm {
    folder: String,
    files: usize,
    tmdb_id: u32,
    #[serde(default)]
    picked: bool,
    new_episodes_only: Option<bool>,
    suggestions: Option<Vec<SuggestionBody>>,
    accept_suggestions: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewForm {
    tmdb_id: u32,
    folders: Vec<PreviewFolder>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewFolder {
    folder: String,
    files: usize,
}

#[derive(Serialize)]
struct ConfirmBody {
    episodes_added: usize,
    new_episodes_only: bool,
    undecided: usize,
}

impl From<ScannedFolder> for ScannedFolderBody {
    fn from(folder: ScannedFolder) -> Self {
        let (matched, to_check) = match folder.outcome {
            FolderOutcome::Matched {
                show,
                wanted,
                to_add,
                listed,
                suggested,
                answers,
            } => {
                let matched = MatchBody {
                    show: ShowBody::from(&show),
                    new_episodes_only: wanted.map(is_new_episodes_only),
                    episodes_to_add: to_add,
                    listed: listed.into_iter().map(ListedFileBody::from).collect(),
                    suggested: suggested.into_iter().map(SuggestionBody::from).collect(),
                    answers: answers.map(|answers| AnswersBody::from(*answers)),
                };
                (Some(matched), None)
            }
            FolderOutcome::ToCheck(reason) => {
                let reason = match reason {
                    ToCheck::NoMatch => "no_match",
                    ToCheck::Unreadable => "unreadable",
                    ToCheck::BadName => "bad_name",
                };
                (None, Some(ToCheckBody { reason }))
            }
        };
        Self {
            folder: folder.name,
            files: folder.files,
            matched,
            to_check,
        }
    }
}

impl From<Answers> for AnswersBody {
    fn from(answers: Answers) -> Self {
        Self {
            accepted: answers.accepted.into(),
            rejected: answers.rejected.into(),
        }
    }
}

impl From<AnswerOutcome> for AnswerOutcomeBody {
    fn from(outcome: AnswerOutcome) -> Self {
        Self {
            episodes_to_add: outcome.to_add,
            listed: outcome
                .listed
                .into_iter()
                .map(ListedFileBody::from)
                .collect(),
        }
    }
}

impl From<Suggestion> for SuggestionBody {
    fn from(suggestion: Suggestion) -> Self {
        Self {
            path: suggestion.path,
            number: suggestion.number.into(),
            on_tmdb: suggestion.on_tmdb,
            suggested: suggestion.suggested.into(),
        }
    }
}

impl From<SuggestionBody> for Suggestion {
    fn from(body: SuggestionBody) -> Self {
        Self {
            path: body.path,
            number: body.number.into(),
            on_tmdb: body.on_tmdb,
            suggested: body.suggested.into(),
        }
    }
}

impl From<ListedFile> for ListedFileBody {
    fn from(file: ListedFile) -> Self {
        Self {
            path: file.path,
            reason: match file.issue {
                FileIssue::NoNumber => "no_number",
                FileIssue::NotOnTmdb => "not_on_tmdb",
                FileIssue::Extra => "extra",
                FileIssue::Special => "special",
                FileIssue::BadName => "bad_name",
                FileIssue::OtherTitle => "other_title",
            },
            episodes: file
                .episodes
                .into_iter()
                .map(EpisodeNumberBody::from)
                .collect(),
            more: file.more,
        }
    }
}

fn not_migrated_bodies(list: Vec<(String, NotMigrated)>) -> Vec<NotMigratedBody> {
    list.into_iter()
        .map(|(title, reason)| NotMigratedBody {
            title,
            reason: match reason {
                NotMigrated::NoTmdbShow => "no_tmdb_show",
                NotMigrated::NoTmdbMovie => "no_tmdb_movie",
                NotMigrated::NoMusicBrainzArtist => "no_musicbrainz_artist",
                NotMigrated::OutsideLibrary => "outside_library",
            },
        })
        .collect()
}

#[derive(Serialize)]
struct Me {
    username: String,
    admin: bool,
}

#[derive(Deserialize)]
struct Search {
    query: String,
}

#[derive(Deserialize)]
struct Subscribe {
    tmdb_id: u32,
}

#[derive(Serialize)]
struct ShowBody {
    tmdb_id: u32,
    title: String,
    first_air_year: Option<u16>,
    poster_url: Option<String>,
}

impl From<&ShowSummary> for ShowBody {
    fn from(show: &ShowSummary) -> Self {
        Self {
            tmdb_id: show.id.get(),
            title: show.title.clone(),
            first_air_year: show.first_air_date.map(AirDate::year),
            poster_url: show.poster_url.clone(),
        }
    }
}

#[derive(Serialize)]
struct MovieBody {
    tmdb_id: u32,
    title: String,
    year: Option<u16>,
    poster_url: Option<String>,
}

impl From<&MovieSummary> for MovieBody {
    fn from(movie: &MovieSummary) -> Self {
        Self {
            tmdb_id: movie.id.get(),
            title: movie.title.clone(),
            year: movie.release_date.map(AirDate::year),
            poster_url: movie.poster_url.clone(),
        }
    }
}

#[derive(Serialize)]
struct PersonBody {
    tmdb_id: u32,
    name: String,
    known_for: Vec<String>,
    profile_url: Option<String>,
}

#[derive(Serialize)]
struct SubscribedPersonBody {
    tmdb_id: u32,
    name: String,
}

impl From<&(TmdbId, String)> for SubscribedPersonBody {
    fn from((id, name): &(TmdbId, String)) -> Self {
        Self {
            tmdb_id: id.get(),
            name: name.clone(),
        }
    }
}

impl From<&PersonSummary> for PersonBody {
    fn from(person: &PersonSummary) -> Self {
        Self {
            tmdb_id: person.id.get(),
            name: person.name.clone(),
            known_for: person.known_for.clone(),
            profile_url: person.profile_url.clone(),
        }
    }
}

#[derive(Deserialize)]
struct SubscribeArtist {
    mbid: String,
}

#[derive(Serialize)]
struct AlbumBody {
    mbid: String,
    title: String,
    year: Option<u16>,
    in_library: bool,
    needs_check: bool,
    import_error: Option<String>,
}

#[derive(Serialize)]
struct ArtistBody {
    mbid: String,
    name: String,
    kind: Option<String>,
    country: Option<String>,
    disambiguation: Option<String>,
}

impl From<&ArtistSummary> for ArtistBody {
    fn from(artist: &ArtistSummary) -> Self {
        Self {
            mbid: artist.id.as_str().to_owned(),
            name: artist.name.clone(),
            kind: artist.kind.clone(),
            country: artist.country.as_ref().map(|c| c.as_str().to_owned()),
            disambiguation: artist.disambiguation.clone(),
        }
    }
}

#[derive(Serialize)]
struct ArtistIdBody<'a> {
    mbid: &'a str,
}

#[derive(Serialize)]
struct MovieSubscriptionBody {
    #[serde(flatten)]
    movie: MovieBody,
    released: bool,
    in_library: bool,
    download: Option<DownloadBody>,
    watched: bool,
}

impl From<&MovieView> for MovieSubscriptionBody {
    fn from(view: &MovieView) -> Self {
        let MovieView {
            movie,
            status,
            download,
            watched,
        } = view;
        Self {
            movie: MovieBody {
                year: movie.year(),
                ..MovieBody::from(&movie.summary)
            },
            released: *status != MovieStatus::NotReleased,
            in_library: *status == MovieStatus::InLibrary,
            download: download.clone().map(DownloadBody::from),
            watched: *watched,
        }
    }
}

#[derive(Serialize)]
struct NewEpisodesOnlyBody {
    wanted_from: Option<String>,
}

#[derive(Serialize)]
struct EpisodeBody {
    season: u16,
    number: u16,
    title: String,
    air_date: Option<String>,
    status: &'static str,
    download: Option<DownloadBody>,
    watched: bool,
    next: bool,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum DownloadBody {
    Searching,
    Downloading { progress: Option<u8> },
    NotFound { searched_at: i64 },
    Failed { searched_at: i64 },
    ImportFailed { error: String },
}

impl From<Download> for DownloadBody {
    fn from(download: Download) -> Self {
        match download {
            Download::Searching => Self::Searching,
            Download::Downloading { progress } => Self::Downloading { progress },
            Download::NotFound { searched_at } => Self::NotFound { searched_at },
            Download::Failed { searched_at } => Self::Failed { searched_at },
            Download::ImportFailed { error } => Self::ImportFailed { error },
        }
    }
}

impl From<&EpisodeView> for EpisodeBody {
    fn from(view: &EpisodeView) -> Self {
        let EpisodeView {
            episode,
            status,
            download,
            watched,
            next,
        } = view;
        Self {
            season: episode.season.get(),
            number: episode.number.get(),
            title: episode.title.clone(),
            air_date: episode.air_date.map(|d| d.to_string()),
            status: match status {
                EpisodeStatus::Library => "library",
                EpisodeStatus::Wanted => "wanted",
                EpisodeStatus::NotAired => "not_aired",
                EpisodeStatus::LeftOut => "left_out",
            },
            download: download.clone().map(DownloadBody::from),
            watched: *watched,
            next: *next,
        }
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(ErrorBody { error: message })).into_response()
}

fn internal_error() -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
}

#[derive(Serialize)]
struct RefusalBody<'a> {
    error: String,
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<&'a str>,
}

fn scan_refused(refusal: ScanRefusal, folder: Option<&str>) -> Response {
    let reason = match refusal {
        ScanRefusal::LibraryMissing => "missing",
        ScanRefusal::LibraryEmpty => "empty",
        ScanRefusal::LibraryUnreadable => "unreadable",
        ScanRefusal::FolderMissing => "folder_missing",
        ScanRefusal::FolderUnreadable => "folder_unreadable",
        ScanRefusal::FewerFiles => "fewer_files",
        ScanRefusal::MatchChanged => "match_changed",
        ScanRefusal::NotSubscribed => "not_subscribed",
        ScanRefusal::SuggestionsNotShown => "reload_page",
    };
    let body = RefusalBody {
        error: refusal.to_string(),
        reason,
        folder,
    };
    (StatusCode::CONFLICT, Json(body)).into_response()
}

fn user_error(e: &Error) -> Response {
    match e {
        Error::ScanRefused(refusal) => scan_refused(*refusal, None),
        Error::FolderRefused { folder, refusal } => scan_refused(*refusal, Some(folder)),
        Error::Forbidden | Error::NotAUser | Error::AdminHasNoAccessTokens => {
            error(StatusCode::FORBIDDEN, &e.to_string())
        }
        Error::UsernameTaken | Error::NotMarkable => error(StatusCode::CONFLICT, &e.to_string()),
        Error::EmptyUsername
        | Error::EmptyPassword
        | Error::EmptyQuery
        | Error::InvalidSonarr
        | Error::SonarrRefused
        | Error::InvalidRadarr
        | Error::RadarrRefused
        | Error::InvalidLidarr
        | Error::LidarrRefused
        | Error::EmptyTokenName
        | Error::TokenNameTooLong
        | Error::PathMapping => error(StatusCode::BAD_REQUEST, &e.to_string()),
        Error::UnknownUser
        | Error::UnknownAccessToken
        | Error::UnknownShow
        | Error::UnknownMovie
        | Error::UnknownPerson
        | Error::UnknownArtist
        | Error::UnknownEpisode => error(StatusCode::NOT_FOUND, &e.to_string()),
        Error::Metadata | Error::Sonarr | Error::Radarr | Error::Lidarr => {
            error(StatusCode::BAD_GATEWAY, &e.to_string())
        }
        _ => internal_error(),
    }
}

/// Builds the application router; every route except the public paths needs a session.
#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one Arc per use case and one entry per route; the binary wires it once"
)]
pub fn router<
    S: SessionStore + UserStore + AccessTokenStore,
    M: Metadata + TvdbLookup + ShowsByYear,
    T: ShowStore + SonarrMigrationStore + LibraryScanStore,
    V: MovieStore + PersonStore + RadarrMigrationStore,
    W: WatchedStore,
    I: Indexer,
    C: TorrentClient,
    P: Pause + Clone,
    A: MusicMetadata,
    R: ArtistStore + LidarrMigrationStore,
    K: SonarrSource,
    D: RadarrSource,
    L: LidarrSource,
    F: ShowFolders,
>(
    auth: Arc<Auth<S>>,
    access_tokens: Arc<AccessTokens<S>>,
    subscriptions: Arc<Subscriptions<M, T, I, C>>,
    movies: Arc<Movies<M, V, I, C, P>>,
    artists: Arc<Artists<A, R>>,
    movie_watching: Arc<MovieWatching<V, W, I, C>>,
    downloads: Arc<Downloads<T, I, C>>,
    watching: Arc<Watching<T, W, I, C>>,
    sonarr_migration: Arc<SonarrMigration<M, T, K>>,
    radarr_migration: Arc<RadarrMigration<M, V, D>>,
    lidarr_migration: Arc<LidarrMigration<A, R, L>>,
    library_scan: Arc<LibraryScan<M, T, F>>,
    web_dir: &Path,
) -> Router {
    let api = Router::new()
        .route("/sign-in", post(sign_in::<S>))
        .route("/sign-out", post(sign_out::<S>))
        .route("/me", get(me))
        .route("/users", get(list_users::<S>).post(create_user::<S>))
        .route("/users/{id}", delete(remove_user::<S>))
        .route(
            "/access-tokens",
            get(list_access_tokens::<S>).post(create_access_token::<S>),
        )
        .route("/access-tokens/{id}", delete(revoke_access_token::<S>))
        .route("/shows", get(search_shows::<M, T, I, C>))
        .route(
            "/subscriptions",
            get(list_subscriptions::<M, T, I, C>).post(subscribe::<M, T, I, C>),
        )
        .route(
            "/subscriptions/{tmdb_id}",
            delete(unsubscribe::<M, T, I, C>),
        )
        .route(
            "/subscriptions/{tmdb_id}/episodes",
            get(list_episodes::<T, W, I, C>),
        )
        .route(
            "/subscriptions/{tmdb_id}/episodes/{season}/{number}/watched",
            put(mark_episode::<T, W, I, C>).delete(unmark_episode::<T, W, I, C>),
        )
        .route(
            "/subscriptions/{tmdb_id}/seasons/{season}/watched",
            put(mark_season::<T, W, I, C>).delete(unmark_season::<T, W, I, C>),
        )
        .route(
            "/subscriptions/{tmdb_id}/search",
            post(search_now::<T, I, C>),
        )
        .route(
            "/subscriptions/{tmdb_id}/new-episodes-only",
            get(new_episodes_only::<M, T, I, C>)
                .put(want_new_episodes::<M, T, I, C>)
                .delete(want_every_episode::<M, T, I, C>),
        )
        .route("/movies", get(search_movies::<M, V, I, C, P>))
        .route(
            "/movie-subscriptions",
            get(list_movie_subscriptions::<V, W, I, C>).post(subscribe_to_movie::<M, V, I, C, P>),
        )
        .route(
            "/movie-subscriptions/{tmdb_id}/watched",
            put(mark_movie::<V, W, I, C>).delete(unmark_movie::<V, W, I, C>),
        )
        .route("/people", get(search_people::<M, V, I, C, P>))
        .route(
            "/person-subscriptions",
            get(list_person_subscriptions::<M, V, I, C, P>)
                .post(subscribe_to_person::<M, V, I, C, P>),
        )
        .route(
            "/person-subscriptions/{tmdb_id}",
            delete(unsubscribe_person::<M, V, I, C, P>),
        )
        .route("/artists", get(search_artists::<A, R>))
        .route(
            "/artist-subscriptions",
            get(list_artist_subscriptions::<A, R>).post(subscribe_to_artist::<A, R>),
        )
        .route(
            "/artist-subscriptions/{mbid}/albums",
            get(list_artist_albums::<A, R>),
        )
        .route("/sonarr-migration", post(migrate_from_sonarr::<M, T, K>))
        .route("/radarr-migration", post(migrate_from_radarr::<M, V, D>))
        .route("/lidarr-migration", post(migrate_from_lidarr::<A, R, L>))
        .route("/library-scan", post(scan_library::<M, T, F>))
        .route(
            "/library-scan/shows",
            post(confirm_scanned_folder::<M, T, F>),
        )
        .route(
            "/library-scan/preview",
            post(preview_scanned_folders::<M, T, F>),
        )
        .fallback(|| async { error(StatusCode::NOT_FOUND, "not found") });
    let web = ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")));
    Router::new()
        .nest("/api", api)
        .route("/mcp", any(mcp::mcp::<S, M, T, V, W, I, C, A, R, P>))
        .fallback_service(web)
        .layer(Extension(access_tokens))
        .layer(Extension(subscriptions))
        .layer(Extension(movies))
        .layer(Extension(artists))
        .layer(Extension(movie_watching))
        .layer(Extension(downloads))
        .layer(Extension(watching))
        .layer(Extension(sonarr_migration))
        .layer(Extension(radarr_migration))
        .layer(Extension(lidarr_migration))
        .layer(Extension(library_scan))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&auth),
            require_session::<S>,
        ))
        .layer(middleware::from_fn(no_store))
        .with_state(auth)
}

fn session_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|pair| pair.trim().strip_prefix("entertainarr_session="))
}

/// Only the first `X-Forwarded-Proto` header, first element, counts; the proxy must overwrite it.
fn is_https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"))
}

fn has_json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
}

fn set_session_cookie(value: &str, max_age: i64, secure: bool) -> Response {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{COOKIE_NAME}={value}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}{secure}"
    ))
    .map_or_else(
        |_| internal_error(),
        |cookie| (StatusCode::NO_CONTENT, [(SET_COOKIE, cookie)]).into_response(),
    )
}

// Hashed `/assets/*` may be cached; anything else can carry session state and must not be.
async fn no_store(req: Request, next: Next) -> Response {
    let cacheable = req.uri().path().starts_with("/assets/");
    let mut res = next.run(req).await;
    if !cacheable {
        res.headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

async fn require_session<S: SessionStore + UserStore>(
    State(auth): State<Arc<Auth<S>>>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if path == "/api/sign-in"
        || path == "/sign-in"
        || path == "/mcp"
        || path.starts_with("/assets/")
    {
        return next.run(req).await;
    }
    let is_api = path == "/api" || path.starts_with("/api/");
    let admin_api = path == "/api/users"
        || path.starts_with("/api/users/")
        || path == "/api/radarr-migration"
        || path == "/api/lidarr-migration"
        || path == "/api/library-scan"
        || path.starts_with("/api/library-scan/");
    let users_page = path == "/users";
    let token = session_token(req.headers()).map(str::to_owned);
    let principal = match token {
        Some(t) => match auth.signed_in(&t).await {
            Ok(principal) => principal,
            Err(_) => return internal_error(),
        },
        None => None,
    };
    let Some(principal) = principal else {
        return if is_api {
            error(StatusCode::UNAUTHORIZED, "not signed in")
        } else {
            (StatusCode::SEE_OTHER, [(LOCATION, "/sign-in")]).into_response()
        };
    };
    if admin_api && let Err(e) = principal.authorize_admin() {
        return user_error(&e);
    }
    // Forms cannot send JSON and cross-origin JSON needs a CORS preflight, which is never granted.
    if is_api
        && !matches!(*req.method(), Method::GET | Method::HEAD)
        && !has_json_content_type(req.headers())
    {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "content type must be application/json",
        );
    }
    let forbidden_page = users_page && principal.authorize_admin().is_err();
    req.extensions_mut().insert(principal);
    let mut res = next.run(req).await;
    if forbidden_page {
        *res.status_mut() = StatusCode::FORBIDDEN;
    }
    res
}

// ponytail: argon2 verify blocks a tokio worker; use spawn_blocking if sign-in load matters.
async fn sign_in<S: SessionStore + UserStore>(
    State(auth): State<Arc<Auth<S>>>,
    headers: HeaderMap,
    Json(credentials): Json<Credentials>,
) -> Response {
    match auth
        .sign_in(&credentials.username, &credentials.password)
        .await
    {
        Ok(Some(token)) => set_session_cookie(&token, SESSION_TTL_SECS, is_https(&headers)),
        Ok(None) => error(StatusCode::UNAUTHORIZED, "wrong username or password"),
        Err(_) => internal_error(),
    }
}

async fn sign_out<S: SessionStore + UserStore>(
    State(auth): State<Arc<Auth<S>>>,
    headers: HeaderMap,
) -> Response {
    let token = session_token(&headers).unwrap_or_default();
    match auth.sign_out(token).await {
        Ok(()) => set_session_cookie("", 0, is_https(&headers)),
        Err(_) => internal_error(),
    }
}

async fn me(Extension(principal): Extension<Principal>) -> Json<Me> {
    Json(Me {
        username: principal.username().to_owned(),
        admin: principal.is_admin(),
    })
}

async fn list_users<S: SessionStore + UserStore>(
    State(auth): State<Arc<Auth<S>>>,
    Extension(principal): Extension<Principal>,
) -> Response {
    match auth.list_users(&principal).await {
        Ok(users) => Json(users.iter().map(UserBody::from).collect::<Vec<_>>()).into_response(),
        Err(e) => user_error(&e),
    }
}

async fn create_user<S: SessionStore + UserStore>(
    State(auth): State<Arc<Auth<S>>>,
    Extension(principal): Extension<Principal>,
    Json(credentials): Json<Credentials>,
) -> Response {
    match auth
        .create_user(&principal, &credentials.username, &credentials.password)
        .await
    {
        Ok(user) => (StatusCode::CREATED, Json(UserBody::from(&user))).into_response(),
        Err(e) => user_error(&e),
    }
}

async fn remove_user<S: SessionStore + UserStore>(
    State(auth): State<Arc<Auth<S>>>,
    Extension(principal): Extension<Principal>,
    UrlPath(id): UrlPath<i64>,
) -> Response {
    match auth.remove_user(&principal, UserId::new(id)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => user_error(&e),
    }
}

async fn list_access_tokens<S: AccessTokenStore>(
    Extension(access_tokens): Extension<Arc<AccessTokens<S>>>,
    Extension(principal): Extension<Principal>,
) -> Response {
    match access_tokens.list(&principal).await {
        Ok(tokens) => {
            Json(tokens.iter().map(AccessTokenBody::from).collect::<Vec<_>>()).into_response()
        }
        Err(e) => user_error(&e),
    }
}

async fn create_access_token<S: AccessTokenStore>(
    Extension(access_tokens): Extension<Arc<AccessTokens<S>>>,
    Extension(principal): Extension<Principal>,
    Json(form): Json<TokenForm>,
) -> Response {
    match access_tokens.create(&principal, &form.name).await {
        Ok((token, secret)) => (
            StatusCode::CREATED,
            Json(CreatedAccessTokenBody {
                id: token.id.get(),
                name: token.name.as_str(),
                created_at: token.created_at,
                token: secret.as_str(),
            }),
        )
            .into_response(),
        Err(e) => user_error(&e),
    }
}

async fn revoke_access_token<S: AccessTokenStore>(
    Extension(access_tokens): Extension<Arc<AccessTokens<S>>>,
    Extension(principal): Extension<Principal>,
    UrlPath(id): UrlPath<i64>,
) -> Response {
    match access_tokens
        .revoke(&principal, AccessTokenId::new(id))
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => user_error(&e),
    }
}

fn show_id(id: u32) -> Result<TmdbId, Response> {
    TmdbId::new(id).ok_or_else(|| user_error(&Error::UnknownShow))
}

fn movie_id(id: u32) -> Result<TmdbId, Response> {
    TmdbId::new(id).ok_or_else(|| user_error(&Error::UnknownMovie))
}

fn person_id(id: u32) -> Result<TmdbId, Response> {
    TmdbId::new(id).ok_or_else(|| user_error(&Error::UnknownPerson))
}

type SharedMovies<M, V, I, C, P> = Arc<Movies<M, V, I, C, P>>;

async fn search_movies<M: Metadata, V: MovieStore, I: Indexer, C: TorrentClient, P: Pause>(
    Extension(movies): Extension<SharedMovies<M, V, I, C, P>>,
    Query(search): Query<Search>,
) -> Response {
    match movies.search(&search.query).await {
        Ok(found) => Json(found.iter().map(MovieBody::from).collect::<Vec<_>>()).into_response(),
        Err(e) => user_error(&e),
    }
}

async fn list_movie_subscriptions<V: MovieStore, W: WatchedStore, I: Indexer, C: TorrentClient>(
    Extension(movie_watching): Extension<Arc<MovieWatching<V, W, I, C>>>,
    Extension(principal): Extension<Principal>,
) -> Response {
    match movie_watching.movies(&principal).await {
        Ok(rows) => Json(
            rows.iter()
                .map(MovieSubscriptionBody::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => user_error(&e),
    }
}

async fn subscribe_to_movie<M: Metadata, V: MovieStore, I: Indexer, C: TorrentClient, P: Pause>(
    Extension(movies): Extension<SharedMovies<M, V, I, C, P>>,
    Json(body): Json<Subscribe>,
) -> Response {
    let id = match movie_id(body.tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    match movies.subscribe(id).await {
        Ok(Subscribed::Created(task)) => {
            if let Some(task) = task {
                spawn_search("Movie", body.tmdb_id, task);
            }
            StatusCode::CREATED.into_response()
        }
        Ok(Subscribed::Existing) => StatusCode::OK.into_response(),
        Err(e) => user_error(&e),
    }
}

async fn search_people<
    M: Metadata,
    V: MovieStore + PersonStore,
    I: Indexer,
    C: TorrentClient,
    P: Pause + Clone,
>(
    Extension(movies): Extension<SharedMovies<M, V, I, C, P>>,
    Query(search): Query<Search>,
) -> Response {
    match movies.search_people(&search.query).await {
        Ok(found) => Json(found.iter().map(PersonBody::from).collect::<Vec<_>>()).into_response(),
        Err(e) => user_error(&e),
    }
}

async fn subscribe_to_person<
    M: Metadata,
    V: MovieStore + PersonStore,
    I: Indexer,
    C: TorrentClient,
    P: Pause + Clone,
>(
    Extension(movies): Extension<SharedMovies<M, V, I, C, P>>,
    Json(body): Json<Subscribe>,
) -> Response {
    let id = match person_id(body.tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    match movies.subscribe_person(id).await {
        Ok(Subscribed::Created(task)) => {
            if let Some(task) = task {
                spawn_search("Person", body.tmdb_id, task);
            }
            StatusCode::CREATED.into_response()
        }
        Ok(Subscribed::Existing) => StatusCode::OK.into_response(),
        Err(e) => user_error(&e),
    }
}

async fn list_person_subscriptions<
    M: Metadata,
    V: MovieStore + PersonStore,
    I: Indexer,
    C: TorrentClient,
    P: Pause + Clone,
>(
    Extension(movies): Extension<SharedMovies<M, V, I, C, P>>,
) -> Response {
    match movies.subscribed_people().await {
        Ok(found) => Json(
            found
                .iter()
                .map(SubscribedPersonBody::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => user_error(&e),
    }
}

async fn unsubscribe_person<
    M: Metadata,
    V: MovieStore + PersonStore,
    I: Indexer,
    C: TorrentClient,
    P: Pause + Clone,
>(
    Extension(movies): Extension<SharedMovies<M, V, I, C, P>>,
    UrlPath(tmdb_id): UrlPath<u32>,
) -> Response {
    let id = match person_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    match movies.unsubscribe_person(id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => user_error(&e),
    }
}

/// Scans the TV Library folder and answers what saving each Show folder would add.
async fn scan_library<M, T, F>(
    Extension(library_scan): Extension<Arc<LibraryScan<M, T, F>>>,
    Extension(principal): Extension<Principal>,
) -> Response
where
    M: Metadata + TvdbLookup + ShowsByYear,
    T: LibraryScanStore,
    F: ShowFolders,
{
    match library_scan.scan(&principal).await {
        Ok(folders) => {
            let folders = folders.into_iter().map(ScannedFolderBody::from).collect();
            Json(ScanBody { folders }).into_response()
        }
        Err(e) => user_error(&e),
    }
}

/// Saves the Show of one scanned folder.
async fn confirm_scanned_folder<M, T, F>(
    Extension(library_scan): Extension<Arc<LibraryScan<M, T, F>>>,
    Extension(principal): Extension<Principal>,
    Json(form): Json<ConfirmForm>,
) -> Response
where
    M: Metadata + TvdbLookup + ShowsByYear,
    T: LibraryScanStore,
    F: ShowFolders,
{
    let show = match show_id(form.tmdb_id) {
        Ok(show) => show,
        Err(res) => return res,
    };
    let suggestions: Option<Vec<Suggestion>> = form
        .suggestions
        .map(|shown| shown.into_iter().map(Suggestion::from).collect());
    let request = ConfirmFolder {
        folder: &form.folder,
        files_seen: form.files,
        show,
        picked: form.picked,
        new_episodes_only: form.new_episodes_only,
        suggestions: suggestions.as_deref(),
        accept_suggestions: form.accept_suggestions,
    };
    match library_scan.confirm(&principal, &request).await {
        Ok(confirmed) => Json(ConfirmBody {
            episodes_added: confirmed.saved.added,
            new_episodes_only: is_new_episodes_only(confirmed.saved.wanted),
            undecided: confirmed.undecided,
        })
        .into_response(),
        Err(e) => user_error(&e),
    }
}

/// What the named folders would add if they were all of one Show. Writes nothing.
async fn preview_scanned_folders<M, T, F>(
    Extension(library_scan): Extension<Arc<LibraryScan<M, T, F>>>,
    Extension(principal): Extension<Principal>,
    Json(form): Json<PreviewForm>,
) -> Response
where
    M: Metadata + TvdbLookup + ShowsByYear,
    T: LibraryScanStore,
    F: ShowFolders,
{
    let show = match show_id(form.tmdb_id) {
        Ok(show) => show,
        Err(res) => return res,
    };
    let folders: Vec<_> = form
        .folders
        .iter()
        .map(|f| (f.folder.as_str(), f.files))
        .collect();
    match library_scan.preview(&principal, show, &folders).await {
        Ok(folders) => {
            let folders = folders.into_iter().map(ScannedFolderBody::from).collect();
            Json(ScanBody { folders }).into_response()
        }
        Err(e) => user_error(&e),
    }
}

/// Runs a sonarr Migration; the form's URL and API key serve this one run and are never logged or stored.
async fn migrate_from_sonarr<M: Metadata + TvdbLookup, T: SonarrMigrationStore, K: SonarrSource>(
    Extension(migration): Extension<Arc<SonarrMigration<M, T, K>>>,
    Extension(principal): Extension<Principal>,
    Json(form): Json<MigrationForm>,
) -> Response {
    let request = MigrationRequest {
        url: &form.url,
        api_key: &form.api_key,
        from: &form.from,
        to: &form.to,
    };
    match migration.run(&principal, &request).await {
        Ok(report) => Json(SonarrMigrationBody::from(report)).into_response(),
        Err(e) => user_error(&e),
    }
}

/// Runs a radarr Migration; the form's URL and API key serve this one run and are never logged or stored.
async fn migrate_from_radarr<M: Metadata, V: RadarrMigrationStore, D: RadarrSource>(
    Extension(migration): Extension<Arc<RadarrMigration<M, V, D>>>,
    Extension(principal): Extension<Principal>,
    Json(form): Json<MigrationForm>,
) -> Response {
    let request = MigrationRequest {
        url: &form.url,
        api_key: &form.api_key,
        from: &form.from,
        to: &form.to,
    };
    match migration.run(&principal, &request).await {
        Ok(report) => Json(RadarrMigrationBody::from(report)).into_response(),
        Err(e) => user_error(&e),
    }
}

/// Runs a lidarr Migration; the form's URL and API key serve this one run and are never logged or stored.
async fn migrate_from_lidarr<
    A: MusicMetadata,
    R: ArtistStore + LidarrMigrationStore,
    L: LidarrSource,
>(
    Extension(migration): Extension<Arc<LidarrMigration<A, R, L>>>,
    Extension(principal): Extension<Principal>,
    Json(form): Json<MigrationForm>,
) -> Response {
    let request = MigrationRequest {
        url: &form.url,
        api_key: &form.api_key,
        from: &form.from,
        to: &form.to,
    };
    match migration.run(&principal, &request).await {
        Ok(report) => Json(LidarrMigrationBody::from(report)).into_response(),
        Err(e) => user_error(&e),
    }
}

type SharedArtists<A, R> = Arc<Artists<A, R>>;

/// Lists the Artists a search finds, in the source's order.
async fn search_artists<A: MusicMetadata, R: ArtistStore>(
    Extension(artists): Extension<SharedArtists<A, R>>,
    Query(search): Query<Search>,
) -> Response {
    match artists.search(&search.query).await {
        Ok(found) => Json(found.iter().map(ArtistBody::from).collect::<Vec<_>>()).into_response(),
        Err(e) => user_error(&e),
    }
}

/// Answers the id the Artist is stored under, which differs from the asked one after a merge.
async fn subscribe_to_artist<A: MusicMetadata, R: ArtistStore>(
    Extension(artists): Extension<SharedArtists<A, R>>,
    Json(body): Json<SubscribeArtist>,
) -> Response {
    let Some(id) = MusicBrainzId::parse(&body.mbid) else {
        return user_error(&Error::UnknownArtist);
    };
    match artists.subscribe(&id).await {
        Ok((stored, created)) => {
            let status = if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (
                status,
                Json(ArtistIdBody {
                    mbid: stored.as_str(),
                }),
            )
                .into_response()
        }
        Err(e) => user_error(&e),
    }
}

/// Lists the subscribed Artists in the store's order.
async fn list_artist_subscriptions<A: MusicMetadata, R: ArtistStore>(
    Extension(artists): Extension<SharedArtists<A, R>>,
) -> Response {
    match artists.list().await {
        Ok(found) => Json(found.iter().map(ArtistBody::from).collect::<Vec<_>>()).into_response(),
        Err(e) => user_error(&e),
    }
}

/// Lists a subscribed Artist's Albums, each with its Library state, whether it Needs check and
/// its last Import error.
async fn list_artist_albums<A: MusicMetadata, R: ArtistStore>(
    Extension(artists): Extension<SharedArtists<A, R>>,
    UrlPath(mbid): UrlPath<String>,
) -> Response {
    let Some(id) = MusicBrainzId::parse(&mbid) else {
        return user_error(&Error::UnknownArtist);
    };
    match artists.albums(&id).await {
        Ok(found) => Json(
            found
                .iter()
                .map(|(album, state)| AlbumBody {
                    mbid: album.id.as_str().to_owned(),
                    title: album.title.clone(),
                    year: album.year,
                    in_library: matches!(state, AlbumState::InLibrary { .. }),
                    needs_check: matches!(state, AlbumState::InLibrary { needs_check: true }),
                    import_error: match state {
                        AlbumState::Wanted { import_error } => import_error.clone(),
                        AlbumState::InLibrary { .. } => None,
                    },
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => user_error(&e),
    }
}

async fn search_shows<M: Metadata, T: ShowStore, I: Indexer, C: TorrentClient>(
    Extension(subscriptions): Extension<Arc<Subscriptions<M, T, I, C>>>,
    Query(search): Query<Search>,
) -> Response {
    match subscriptions.search(&search.query).await {
        Ok(shows) => Json(shows.iter().map(ShowBody::from).collect::<Vec<_>>()).into_response(),
        Err(e) => user_error(&e),
    }
}

async fn list_subscriptions<M: Metadata, T: ShowStore, I: Indexer, C: TorrentClient>(
    Extension(subscriptions): Extension<Arc<Subscriptions<M, T, I, C>>>,
) -> Response {
    match subscriptions.list().await {
        Ok(shows) => Json(shows.iter().map(ShowBody::from).collect::<Vec<_>>()).into_response(),
        Err(e) => user_error(&e),
    }
}

async fn subscribe<M: Metadata, T: ShowStore, I: Indexer, C: TorrentClient>(
    Extension(subscriptions): Extension<Arc<Subscriptions<M, T, I, C>>>,
    Json(body): Json<Subscribe>,
) -> Response {
    let id = match show_id(body.tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    match subscriptions.subscribe(id).await {
        Ok(Subscribed::Created(task)) => {
            if let Some(task) = task {
                spawn_search("Show", body.tmdb_id, task);
            }
            StatusCode::CREATED.into_response()
        }
        Ok(Subscribed::Existing) => StatusCode::OK.into_response(),
        Err(e) => user_error(&e),
    }
}

async fn unsubscribe<M: Metadata, T: ShowStore, I: Indexer, C: TorrentClient>(
    Extension(subscriptions): Extension<Arc<Subscriptions<M, T, I, C>>>,
    UrlPath(tmdb_id): UrlPath<u32>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    match subscriptions.unsubscribe(id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => user_error(&e),
    }
}

async fn new_episodes_only<M: Metadata, T: ShowStore, I: Indexer, C: TorrentClient>(
    Extension(subscriptions): Extension<Arc<Subscriptions<M, T, I, C>>>,
    UrlPath(tmdb_id): UrlPath<u32>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    match subscriptions.wanted_episodes(id).await {
        Ok(wanted) => Json(NewEpisodesOnlyBody {
            wanted_from: match wanted {
                WantedEpisodes::Everything => None,
                WantedEpisodes::AiringFrom(date) => Some(date.to_string()),
            },
        })
        .into_response(),
        Err(e) => user_error(&e),
    }
}

async fn want_new_episodes<M: Metadata, T: ShowStore, I: Indexer, C: TorrentClient>(
    Extension(subscriptions): Extension<Arc<Subscriptions<M, T, I, C>>>,
    UrlPath(tmdb_id): UrlPath<u32>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    no_content(subscriptions.want_new_episodes(id).await)
}

async fn want_every_episode<M: Metadata, T: ShowStore, I: Indexer, C: TorrentClient>(
    Extension(subscriptions): Extension<Arc<Subscriptions<M, T, I, C>>>,
    UrlPath(tmdb_id): UrlPath<u32>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    no_content(subscriptions.want_every_episode(id).await)
}

async fn list_episodes<T: ShowStore, W: WatchedStore, I: Indexer, C: TorrentClient>(
    Extension(watching): Extension<Arc<Watching<T, W, I, C>>>,
    Extension(principal): Extension<Principal>,
    UrlPath(tmdb_id): UrlPath<u32>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    match watching.episodes(&principal, id).await {
        Ok(episodes) => {
            Json(episodes.iter().map(EpisodeBody::from).collect::<Vec<_>>()).into_response()
        }
        Err(e) => user_error(&e),
    }
}

fn no_content(result: Result<(), Error>) -> Response {
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => user_error(&e),
    }
}

async fn mark_episode<T: ShowStore, W: WatchedStore, I: Indexer, C: TorrentClient>(
    Extension(watching): Extension<Arc<Watching<T, W, I, C>>>,
    Extension(principal): Extension<Principal>,
    UrlPath((tmdb_id, season, number)): UrlPath<(u32, u16, u16)>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    let (season, number) = (SeasonNumber::new(season), EpisodeNumber::new(number));
    no_content(watching.mark(&principal, id, season, number).await)
}

async fn unmark_episode<T: ShowStore, W: WatchedStore, I: Indexer, C: TorrentClient>(
    Extension(watching): Extension<Arc<Watching<T, W, I, C>>>,
    Extension(principal): Extension<Principal>,
    UrlPath((tmdb_id, season, number)): UrlPath<(u32, u16, u16)>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    let (season, number) = (SeasonNumber::new(season), EpisodeNumber::new(number));
    no_content(watching.unmark(&principal, id, season, number).await)
}

async fn mark_movie<V: MovieStore, W: WatchedStore, I: Indexer, C: TorrentClient>(
    Extension(movie_watching): Extension<Arc<MovieWatching<V, W, I, C>>>,
    Extension(principal): Extension<Principal>,
    UrlPath(tmdb_id): UrlPath<u32>,
) -> Response {
    let id = match movie_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    no_content(movie_watching.mark(&principal, id).await)
}

async fn unmark_movie<V: MovieStore, W: WatchedStore, I: Indexer, C: TorrentClient>(
    Extension(movie_watching): Extension<Arc<MovieWatching<V, W, I, C>>>,
    Extension(principal): Extension<Principal>,
    UrlPath(tmdb_id): UrlPath<u32>,
) -> Response {
    let id = match movie_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    no_content(movie_watching.unmark(&principal, id).await)
}

async fn mark_season<T: ShowStore, W: WatchedStore, I: Indexer, C: TorrentClient>(
    Extension(watching): Extension<Arc<Watching<T, W, I, C>>>,
    Extension(principal): Extension<Principal>,
    UrlPath((tmdb_id, season)): UrlPath<(u32, u16)>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    no_content(
        watching
            .mark_season(&principal, id, SeasonNumber::new(season))
            .await,
    )
}

async fn unmark_season<T: ShowStore, W: WatchedStore, I: Indexer, C: TorrentClient>(
    Extension(watching): Extension<Arc<Watching<T, W, I, C>>>,
    Extension(principal): Extension<Principal>,
    UrlPath((tmdb_id, season)): UrlPath<(u32, u16)>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    no_content(
        watching
            .unmark_season(&principal, id, SeasonNumber::new(season))
            .await,
    )
}

#[expect(
    clippy::print_stderr,
    reason = "a failed background search has no other log line"
)]
fn spawn_search(
    kind: &'static str,
    tmdb_id: u32,
    task: impl Future<Output = Result<(), Error>> + Send + 'static,
) {
    tokio::spawn(async move {
        if let Err(e) = task.await {
            eprintln!("search of {kind} {tmdb_id} failed: {e}");
        }
    });
}

async fn search_now<T: ShowStore, I: Indexer, C: TorrentClient>(
    Extension(downloads): Extension<Arc<Downloads<T, I, C>>>,
    UrlPath(tmdb_id): UrlPath<u32>,
) -> Response {
    let id = match show_id(tmdb_id) {
        Ok(id) => id,
        Err(res) => return res,
    };
    match downloads.search(id).await {
        Ok(task) => {
            if let Some(task) = task {
                spawn_search("Show", tmdb_id, task);
            }
            StatusCode::ACCEPTED.into_response()
        }
        Err(e) => user_error(&e),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::ffi::{OsStr, OsString};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

    use axum::body::{Body, to_bytes};
    use entertainarr_core::{
        AddError, Admin, Album, AlbumQuery, Artist, CountryCode, DownloadLink, DownloadedFile,
        Episode, EpisodeQuery, InfoHash, LastSearch, LidarrAlbum, LidarrArtist, Movie,
        MovieDownloads, MovieQuery, MovieStore, MovieSummary, PasswordHash, Person, PersonSummary,
        RadarrMovie, Release, ReleaseRules, SavedShow, SearchOutcome, SeasonNumber, Session, Show,
        ShowFolder, SonarrFile, SonarrShow, StoredShow, TokenName, Torrent, TvdbId, User, UserId,
        Username, hash_password,
    };
    use tower::ServiceExt;

    use super::*;

    const SENTINEL: &str = "SENTINEL-7f3a";
    const JSON: &str = "application/json";

    type Rows = Arc<Mutex<HashMap<Vec<u8>, (i64, Option<UserId>)>>>;
    type Users = Arc<Mutex<Vec<(User, String)>>>;
    type Tokens = Arc<Mutex<Vec<(AccessToken, UserId, Vec<u8>)>>>;

    #[derive(Clone, Default)]
    struct Fake {
        rows: Rows,
        users: Users,
        tokens: Tokens,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl AccessTokenStore for Fake {
        async fn insert_access_token(
            &self,
            user: UserId,
            name: &TokenName,
            token_hash: &[u8],
            created_at: i64,
        ) -> Result<AccessTokenId, Error> {
            let mut tokens = self.tokens.lock().expect("lock");
            let id = AccessTokenId::new(tokens.last().map_or(1, |(t, _, _)| t.id.get() + 1));
            let token = AccessToken {
                id,
                name: name.clone(),
                created_at,
            };
            tokens.push((token, user, token_hash.to_vec()));
            Ok(id)
        }
        async fn access_tokens(&self, user: UserId) -> Result<Vec<AccessToken>, Error> {
            let tokens = self.tokens.lock().expect("lock");
            Ok(tokens
                .iter()
                .filter(|(_, owner, _)| *owner == user)
                .map(|(t, _, _)| t.clone())
                .collect())
        }
        async fn delete_access_token(
            &self,
            user: UserId,
            id: AccessTokenId,
        ) -> Result<bool, Error> {
            let mut tokens = self.tokens.lock().expect("lock");
            let before = tokens.len();
            tokens.retain(|(t, owner, _)| !(*owner == user && t.id == id));
            Ok(tokens.len() < before)
        }
        async fn find_access_token(&self, token_hash: &[u8]) -> Result<Option<User>, Error> {
            let tokens = self.tokens.lock().expect("lock");
            let Some((_, owner, _)) = tokens.iter().find(|(_, _, h)| h == token_hash) else {
                return Ok(None);
            };
            let users = self.users.lock().expect("lock");
            Ok(users
                .iter()
                .find(|(u, _)| u.id == *owner)
                .map(|(u, _)| u.clone()))
        }
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl SessionStore for Fake {
        async fn insert(
            &self,
            token_hash: &[u8],
            user: Option<UserId>,
            expires_at: i64,
        ) -> Result<(), Error> {
            self.rows
                .lock()
                .expect("lock")
                .insert(token_hash.to_vec(), (expires_at, user));
            Ok(())
        }
        async fn find(&self, token_hash: &[u8]) -> Result<Option<Session>, Error> {
            let rows = self.rows.lock().expect("lock");
            let Some(&(expires_at, user)) = rows.get(token_hash) else {
                return Ok(None);
            };
            let user = match user {
                None => None,
                Some(id) => {
                    let users = self.users.lock().expect("lock");
                    match users.iter().find(|(u, _)| u.id == id) {
                        Some((u, _)) => Some(u.clone()),
                        None => return Ok(None),
                    }
                }
            };
            Ok(Some(Session { expires_at, user }))
        }
        async fn delete(&self, token_hash: &[u8]) -> Result<(), Error> {
            self.rows.lock().expect("lock").remove(token_hash);
            Ok(())
        }
        async fn delete_expired(&self, now: i64) -> Result<(), Error> {
            self.rows
                .lock()
                .expect("lock")
                .retain(|_, (at, _)| *at > now);
            Ok(())
        }
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl UserStore for Fake {
        async fn insert_user(
            &self,
            username: &Username,
            hash: &PasswordHash,
        ) -> Result<UserId, Error> {
            let mut users = self.users.lock().expect("lock");
            let id = UserId::new(users.last().map_or(1, |(u, _)| u.id.get() + 1));
            let user = User {
                id,
                username: username.clone(),
            };
            users.push((user, hash.as_str().to_owned()));
            Ok(id)
        }
        async fn find_user(
            &self,
            username: &Username,
        ) -> Result<Option<(User, PasswordHash)>, Error> {
            let users = self.users.lock().expect("lock");
            let Some((user, hash)) = users
                .iter()
                .find(|(u, _)| u.username.key() == username.key())
            else {
                return Ok(None);
            };
            Ok(Some((user.clone(), PasswordHash::new(hash.clone())?)))
        }
        async fn list_users(&self) -> Result<Vec<User>, Error> {
            let users = self.users.lock().expect("lock");
            Ok(users.iter().map(|(u, _)| u.clone()).collect())
        }
        async fn delete_user(&self, id: UserId) -> Result<bool, Error> {
            let mut users = self.users.lock().expect("lock");
            let before = users.len();
            users.retain(|(u, _)| u.id != id);
            Ok(users.len() < before)
        }
    }

    type Stored = Vec<(ShowSummary, Vec<(Episode, bool)>)>;

    type StoredSearches = Vec<(TmdbId, SeasonNumber, EpisodeNumber, LastSearch)>;

    #[derive(Clone, Default)]
    struct FakeShows {
        rows: Arc<Mutex<Stored>>,
        searches: Arc<Mutex<StoredSearches>>,
        wanted_from: Arc<Mutex<BTreeMap<u32, AirDate>>>,
        down: Arc<AtomicBool>,
        saves: Arc<AtomicUsize>,
    }

    impl FakeShows {
        fn seed_search(&self, id: u32, season: u16, number: u16, last: LastSearch) {
            self.searches.lock().expect("lock").push((
                TmdbId::new(id).expect("id"),
                SeasonNumber::new(season),
                EpisodeNumber::new(number),
                last,
            ));
        }

        fn mark_in_library(&self, id: u32, season: u16, number: u16) {
            let mut rows = self.rows.lock().expect("lock");
            let (_, episodes) = rows
                .iter_mut()
                .find(|(s, _)| s.id.get() == id)
                .expect("show");
            for (e, in_library) in episodes.iter_mut() {
                if (e.season.get(), e.number.get()) == (season, number) {
                    *in_library = true;
                }
            }
        }
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl ShowStore for FakeShows {
        async fn insert_show(&self, show: &Show) -> Result<bool, Error> {
            let mut rows = self.rows.lock().expect("lock");
            if rows.iter().any(|(s, _)| s.id == show.summary.id) {
                return Ok(false);
            }
            let mut episodes: Vec<_> = show.episodes.iter().cloned().map(|e| (e, false)).collect();
            episodes.sort_by_key(|(e, _)| (e.season, e.number));
            rows.push((show.summary.clone(), episodes));
            Ok(true)
        }
        async fn update_episodes(&self, _: TmdbId, _: &[Episode]) -> Result<bool, Error> {
            Ok(false)
        }
        async fn list_shows(&self) -> Result<Vec<ShowSummary>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Store);
            }
            let rows = self.rows.lock().expect("lock");
            let mut shows: Vec<_> = rows.iter().map(|(s, _)| s.clone()).collect();
            shows.sort_by(|a, b| (&a.title, a.id).cmp(&(&b.title, b.id)));
            Ok(shows)
        }
        async fn show_episodes(&self, id: TmdbId) -> Result<Option<Vec<(Episode, bool)>>, Error> {
            let rows = self.rows.lock().expect("lock");
            Ok(rows
                .iter()
                .find(|(s, _)| s.id == id)
                .map(|(_, episodes)| episodes.clone()))
        }
        async fn delete_show(&self, id: TmdbId) -> Result<bool, Error> {
            let mut rows = self.rows.lock().expect("lock");
            let before = rows.len();
            rows.retain(|(s, _)| s.id != id);
            self.wanted_from.lock().expect("lock").remove(&id.get());
            Ok(rows.len() < before)
        }
        async fn wanted_episodes(&self, id: TmdbId) -> Result<Option<WantedEpisodes>, Error> {
            let rows = self.rows.lock().expect("lock");
            let wanted_from = self.wanted_from.lock().expect("lock");
            Ok(rows.iter().any(|(s, _)| s.id == id).then(|| {
                let from = wanted_from.get(&id.get()).copied();
                from.map_or(WantedEpisodes::Everything, WantedEpisodes::AiringFrom)
            }))
        }
        async fn set_wanted_episodes(
            &self,
            id: TmdbId,
            wanted: WantedEpisodes,
        ) -> Result<bool, Error> {
            if self.wanted_episodes(id).await?.is_none() {
                return Ok(false);
            }
            let mut wanted_from = self.wanted_from.lock().expect("lock");
            match wanted {
                WantedEpisodes::Everything => {
                    wanted_from.remove(&id.get());
                }
                WantedEpisodes::AiringFrom(from) => {
                    wanted_from.entry(id.get()).or_insert(from);
                }
            }
            Ok(true)
        }
        async fn searches(
            &self,
            id: TmdbId,
        ) -> Result<Vec<(SeasonNumber, EpisodeNumber, LastSearch)>, Error> {
            let searches = self.searches.lock().expect("lock");
            Ok(searches
                .iter()
                .filter(|(show, ..)| *show == id)
                .map(|(_, season, number, last)| (*season, *number, last.clone()))
                .collect())
        }
        async fn record_search(
            &self,
            _: TmdbId,
            _: SeasonNumber,
            _: EpisodeNumber,
            _: &LastSearch,
        ) -> Result<(), Error> {
            Ok(())
        }
        async fn claim_download(
            &self,
            _: TmdbId,
            _: SeasonNumber,
            _: EpisodeNumber,
            _: &InfoHash,
            _: i64,
        ) -> Result<bool, Error> {
            Ok(true)
        }
        async fn release_download(
            &self,
            _: TmdbId,
            _: SeasonNumber,
            _: EpisodeNumber,
            _: &InfoHash,
            _: i64,
        ) -> Result<(), Error> {
            Ok(())
        }
        async fn mark_imported(
            &self,
            _: TmdbId,
            _: SeasonNumber,
            _: EpisodeNumber,
            _: &InfoHash,
        ) -> Result<bool, Error> {
            Ok(false)
        }
        async fn record_import_failure(
            &self,
            _: TmdbId,
            _: SeasonNumber,
            _: EpisodeNumber,
            _: &InfoHash,
            _: &str,
        ) -> Result<(), Error> {
            Ok(())
        }
    }

    type Marks = Arc<Mutex<BTreeSet<(i64, u32, SeasonNumber, EpisodeNumber)>>>;

    #[derive(Clone, Default)]
    struct FakeWatched {
        marks: Marks,
        movie_marks: Arc<Mutex<BTreeSet<(i64, u32)>>>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl WatchedStore for FakeWatched {
        async fn watched(
            &self,
            user: UserId,
            show: TmdbId,
        ) -> Result<Vec<(SeasonNumber, EpisodeNumber)>, Error> {
            let marks = self.marks.lock().expect("lock");
            Ok(marks
                .iter()
                .filter(|(u, s, ..)| (*u, *s) == (user.get(), show.get()))
                .map(|(_, _, season, number)| (*season, *number))
                .collect())
        }
        async fn mark_watched(
            &self,
            user: UserId,
            show: TmdbId,
            episodes: &[(SeasonNumber, EpisodeNumber)],
        ) -> Result<(), Error> {
            let mut marks = self.marks.lock().expect("lock");
            for (season, number) in episodes {
                marks.insert((user.get(), show.get(), *season, *number));
            }
            Ok(())
        }
        async fn unmark_watched(
            &self,
            user: UserId,
            show: TmdbId,
            episodes: &[(SeasonNumber, EpisodeNumber)],
        ) -> Result<(), Error> {
            let mut marks = self.marks.lock().expect("lock");
            for (season, number) in episodes {
                marks.remove(&(user.get(), show.get(), *season, *number));
            }
            Ok(())
        }
        async fn watched_movies(&self, user: UserId) -> Result<Vec<TmdbId>, Error> {
            let marks = self.movie_marks.lock().expect("lock");
            Ok(marks
                .iter()
                .filter(|(u, _)| *u == user.get())
                .filter_map(|(_, movie)| TmdbId::new(*movie))
                .collect())
        }
        async fn mark_movie_watched(&self, user: UserId, movie: TmdbId) -> Result<(), Error> {
            self.movie_marks
                .lock()
                .expect("lock")
                .insert((user.get(), movie.get()));
            Ok(())
        }
        async fn unmark_movie_watched(&self, user: UserId, movie: TmdbId) -> Result<(), Error> {
            self.movie_marks
                .lock()
                .expect("lock")
                .remove(&(user.get(), movie.get()));
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct FakeMovies {
        rows: Arc<Mutex<Vec<Movie>>>,
        searches: Arc<Mutex<Vec<(TmdbId, LastSearch)>>>,
        library: Arc<Mutex<Vec<TmdbId>>>,
        people: Arc<Mutex<Vec<(TmdbId, String)>>>,
        direct: Arc<Mutex<Vec<TmdbId>>>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl MovieStore for FakeMovies {
        async fn insert_movie(&self, movie: &Movie) -> Result<bool, Error> {
            let mut direct = self.direct.lock().expect("lock");
            if direct.contains(&movie.summary.id) {
                return Ok(false);
            }
            direct.push(movie.summary.id);
            let mut rows = self.rows.lock().expect("lock");
            if !rows.iter().any(|m| m.summary.id == movie.summary.id) {
                rows.push(movie.clone());
            }
            Ok(true)
        }
        async fn update_movie(&self, _: &Movie) -> Result<bool, Error> {
            Ok(false)
        }
        async fn list_movies(&self) -> Result<Vec<Movie>, Error> {
            let mut rows = self.rows.lock().expect("lock").clone();
            rows.sort_by(|a, b| {
                (&a.summary.title, a.summary.id).cmp(&(&b.summary.title, b.summary.id))
            });
            Ok(rows)
        }
        async fn movie_searches(&self) -> Result<Vec<(TmdbId, LastSearch)>, Error> {
            Ok(self.searches.lock().expect("lock").clone())
        }
        async fn record_movie_search(&self, _: TmdbId, _: &LastSearch) -> Result<(), Error> {
            Ok(())
        }
        async fn claim_movie_download(
            &self,
            _: TmdbId,
            _: &InfoHash,
            _: i64,
        ) -> Result<bool, Error> {
            Ok(false)
        }
        async fn release_movie_download(
            &self,
            _: TmdbId,
            _: &InfoHash,
            _: i64,
        ) -> Result<(), Error> {
            Ok(())
        }
        async fn library_movies(&self) -> Result<Vec<TmdbId>, Error> {
            Ok(self.library.lock().expect("lock").clone())
        }
        async fn mark_movie_imported(&self, _: TmdbId, _: &InfoHash) -> Result<bool, Error> {
            Ok(false)
        }
        async fn record_movie_import_failure(
            &self,
            _: TmdbId,
            _: &InfoHash,
            _: &str,
        ) -> Result<(), Error> {
            Ok(())
        }
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl PersonStore for FakeMovies {
        async fn insert_person(
            &self,
            id: TmdbId,
            name: &str,
            _: Option<&str>,
            movies: &[Movie],
        ) -> Result<bool, Error> {
            let mut people = self.people.lock().expect("lock");
            if people.iter().any(|(stored, _)| *stored == id) {
                return Ok(false);
            }
            people.push((id, name.to_owned()));
            let mut rows = self.rows.lock().expect("lock");
            for movie in movies {
                if !rows.iter().any(|m| m.summary.id == movie.summary.id) {
                    rows.push(movie.clone());
                }
            }
            Ok(true)
        }
        async fn people(&self) -> Result<Vec<(TmdbId, Vec<TmdbId>)>, Error> {
            Ok(Vec::new())
        }
        async fn cover_movies(&self, _: TmdbId, _: &[Movie]) -> Result<bool, Error> {
            Ok(false)
        }
        async fn subscribed_people(&self) -> Result<Vec<(TmdbId, String)>, Error> {
            let mut found = self.people.lock().expect("lock").clone();
            found.sort_by(|a, b| (&a.1, a.0).cmp(&(&b.1, b.0)));
            Ok(found)
        }
        async fn delete_person(&self, id: TmdbId) -> Result<bool, Error> {
            let mut people = self.people.lock().expect("lock");
            let before = people.len();
            people.retain(|(stored, _)| *stored != id);
            Ok(people.len() < before)
        }
    }

    struct FakeMetadata {
        shows: Vec<Show>,
        movies: Vec<Movie>,
        people: Vec<PersonSummary>,
        persons: Vec<Person>,
        down: Arc<AtomicBool>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl Metadata for FakeMetadata {
        async fn search_shows(&self, query: &str) -> Result<Vec<ShowSummary>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            // Only the exact trimmed query matches, so an untrimmed one fails here.
            if query != "office" {
                return Ok(vec![]);
            }
            Ok([1, 3]
                .map(|id| self.shows.iter().find(|s| s.summary.id.get() == id))
                .into_iter()
                .flatten()
                .map(|s| s.summary.clone())
                .collect())
        }
        async fn show(&self, id: TmdbId) -> Result<Option<Show>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            Ok(self.shows.iter().find(|s| s.summary.id == id).cloned())
        }
        async fn search_movies(&self, query: &str) -> Result<Vec<MovieSummary>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            if query != "movie" {
                return Ok(vec![]);
            }
            Ok(self.movies.iter().map(|m| m.summary.clone()).collect())
        }
        async fn movie(&self, id: TmdbId) -> Result<Option<Movie>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            Ok(self.movies.iter().find(|m| m.summary.id == id).cloned())
        }
        async fn search_people(&self, query: &str) -> Result<Vec<PersonSummary>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            if query != "person" {
                return Ok(vec![]);
            }
            Ok(self.people.clone())
        }
        async fn person(&self, id: TmdbId) -> Result<Option<Person>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            Ok(self.persons.iter().find(|p| p.id == id).cloned())
        }
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl TvdbLookup for FakeMetadata {
        async fn show_by_tvdb(&self, id: TvdbId) -> Result<Option<TmdbId>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            // TVDB 73244 is The Office, TMDB 1; TVDB 2 to 4 are the Shows of the same TMDB id.
            Ok(match id.get() {
                73244 => TmdbId::new(1),
                id @ 2..=4 => TmdbId::new(id),
                _ => None,
            })
        }
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl ShowsByYear for FakeMetadata {
        async fn shows_by_year(&self, _: &str, year: u16) -> Result<Vec<ShowSummary>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            Ok(self
                .shows
                .iter()
                .map(|s| s.summary.clone())
                .filter(|s| s.first_air_date.is_some_and(|date| date.year() == year))
                .collect())
        }
    }

    impl LibraryScanStore for FakeShows {
        async fn stored_show(&self, id: TmdbId) -> Result<Option<StoredShow>, Error> {
            let Some(wanted) = self.wanted_episodes(id).await? else {
                return Ok(None);
            };
            let episodes = self.show_episodes(id).await?.unwrap_or_default();
            let library = episodes
                .into_iter()
                .filter(|(_, in_library)| *in_library)
                .map(|(e, _)| (e.season, e.number, None))
                .collect();
            Ok(Some(StoredShow { wanted, library }))
        }
        fn shows_with_files_under(
            &self,
            _: &str,
        ) -> impl Future<Output = Result<Vec<TmdbId>, Error>> + Send {
            std::future::ready(Ok(Vec::new()))
        }
        async fn save_scanned_show(
            &self,
            show: &Show,
            files: &[(SeasonNumber, EpisodeNumber, String)],
            wanted: Option<WantedEpisodes>,
        ) -> Result<Option<SavedShow>, Error> {
            let id = show.summary.id;
            if let Some(wanted) = wanted
                && self.insert_show(show).await?
            {
                self.set_wanted_episodes(id, wanted).await?;
            }
            let Some(wanted) = self.wanted_episodes(id).await? else {
                return Ok(None);
            };
            let episodes = self.show_episodes(id).await?.unwrap_or_default();
            let mut added = 0;
            for (season, number, _) in files {
                if episodes.iter().any(|(e, in_library)| {
                    (e.season, e.number) == (*season, *number) && !in_library
                }) {
                    self.mark_in_library(id.get(), season.get(), number.get());
                    added += 1;
                }
            }
            self.saves.fetch_add(1, Ordering::Relaxed);
            Ok(Some(SavedShow { added, wanted }))
        }
    }

    type NamedFolder = (OsString, Result<ShowFolder, ScanRefusal>);

    /// Show folders by name; reading one gives its content or its refusal, and any other is missing.
    #[derive(Clone, Default)]
    struct FakeFolders {
        folders: Arc<Mutex<Vec<NamedFolder>>>,
        refusal: Arc<Mutex<Option<ScanRefusal>>>,
        calls: Arc<AtomicUsize>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl ShowFolders for FakeFolders {
        async fn names(&self) -> Result<Vec<OsString>, Error> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if let Some(refusal) = *self.refusal.lock().expect("lock") {
                return Err(Error::ScanRefused(refusal));
            }
            let folders = self.folders.lock().expect("lock");
            Ok(folders.iter().map(|(name, _)| name.clone()).collect())
        }
        async fn read(&self, name: &OsStr) -> Result<ShowFolder, Error> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let folders = self.folders.lock().expect("lock");
            let folder = folders.iter().find(|(n, _)| n == name);
            folder
                .map_or(Err(ScanRefusal::FolderMissing), |(_, folder)| {
                    folder.clone()
                })
                .map_err(Error::ScanRefused)
        }
    }

    fn folder(name: &str, tvdb_id: Option<u32>, files: &[&str]) -> NamedFolder {
        let folder = ShowFolder {
            files: files.iter().map(PathBuf::from).collect(),
            tvdb_id: tvdb_id.and_then(TvdbId::new),
        };
        (name.into(), Ok(folder))
    }

    impl SonarrMigrationStore for FakeShows {
        async fn migrate_show(
            &self,
            show: &Show,
            files: &[(SeasonNumber, EpisodeNumber, String)],
        ) -> Result<(), Error> {
            self.insert_show(show).await?;
            for (season, number, _) in files {
                self.mark_in_library(show.summary.id.get(), season.get(), number.get());
            }
            Ok(())
        }
    }

    impl RadarrMigrationStore for FakeMovies {
        async fn migrate_movie(&self, movie: &Movie, path: Option<&str>) -> Result<(), Error> {
            self.insert_movie(movie).await?;
            if path.is_some() {
                self.library.lock().expect("lock").push(movie.summary.id);
            }
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct FakeRadarr {
        calls: Arc<AtomicUsize>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl RadarrSource for FakeRadarr {
        async fn movies(&self, _url: &str, api_key: &str) -> Result<Vec<RadarrMovie>, Error> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            match api_key {
                "refused-key" => return Err(Error::RadarrRefused),
                "broken-key" => return Err(Error::Radarr),
                _ => {}
            }
            let movie = |title: &str, id, path: Option<&str>| RadarrMovie {
                title: title.to_owned(),
                tmdb_id: TmdbId::new(id),
                has_file: path.is_some(),
                path: path.map(str::to_owned),
            };
            Ok(vec![
                movie("Zulu Movie", 11, Some("/data/movies/zulu.mkv")),
                movie("No Id", 0, None),
                movie("Unknown Movie", 99, None),
            ])
        }
    }

    #[derive(Clone, Default)]
    struct FakeSonarr {
        calls: Arc<AtomicUsize>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl SonarrSource for FakeSonarr {
        async fn shows(&self, _url: &str, api_key: &str) -> Result<Vec<SonarrShow>, Error> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            match api_key {
                "refused-key" => return Err(Error::SonarrRefused),
                "broken-key" => return Err(Error::Sonarr),
                _ => {}
            }
            let file = |season, number, path: &str| SonarrFile {
                season: SeasonNumber::new(season),
                number: EpisodeNumber::new(number),
                path: Some(path.to_owned()),
            };
            Ok(vec![
                SonarrShow {
                    title: "The Office".to_owned(),
                    tvdb_id: TvdbId::new(73244),
                    files: vec![
                        file(1, 1, "/data/tv/office/s01e01.mkv"),
                        file(1, 9, "/data/tv/office/s01e09.mkv"),
                    ],
                },
                SonarrShow {
                    title: "Unknown Show".to_owned(),
                    tvdb_id: TvdbId::new(5),
                    files: vec![],
                },
                SonarrShow {
                    title: "Elsewhere".to_owned(),
                    tvdb_id: TvdbId::new(73244),
                    files: vec![file(1, 2, "/downloads/elsewhere.mkv")],
                },
            ])
        }
    }

    struct FakeMusic {
        found: Vec<ArtistSummary>,
        artists: Vec<(MusicBrainzId, Artist)>,
        down: Arc<AtomicBool>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl MusicMetadata for FakeMusic {
        async fn search_artists(&self, query: &str) -> Result<Vec<ArtistSummary>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            // Only the exact trimmed query matches, so an untrimmed one fails here.
            if query != "artist" {
                return Ok(vec![]);
            }
            Ok(self.found.clone())
        }
        async fn artist(&self, id: &MusicBrainzId) -> Result<Option<Artist>, Error> {
            if self.down.load(Ordering::Relaxed) {
                return Err(Error::Metadata);
            }
            Ok(self
                .artists
                .iter()
                .find(|(known, _)| known == id)
                .map(|(_, artist)| artist.clone()))
        }
        async fn track_counts(&self, _album: &MusicBrainzId) -> Result<Vec<u32>, Error> {
            Ok(vec![])
        }
    }

    #[derive(Clone, Default)]
    struct FakeArtistStore {
        artists: Arc<Mutex<Vec<Artist>>>,
        states: Arc<Mutex<Vec<(MusicBrainzId, AlbumState)>>>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl ArtistStore for FakeArtistStore {
        async fn insert_artist(&self, artist: &Artist) -> Result<bool, Error> {
            let mut artists = self.artists.lock().expect("lock");
            if artists.iter().any(|a| a.summary.id == artist.summary.id) {
                return Ok(false);
            }
            artists.push(artist.clone());
            Ok(true)
        }
        async fn cover_albums(&self, _: &MusicBrainzId, _: &[Album]) -> Result<bool, Error> {
            Ok(false)
        }
        async fn artists(&self) -> Result<Vec<ArtistSummary>, Error> {
            let artists = self.artists.lock().expect("lock");
            Ok(artists.iter().map(|a| a.summary.clone()).collect())
        }
        async fn albums(
            &self,
            id: &MusicBrainzId,
        ) -> Result<Option<Vec<(Album, AlbumState)>>, Error> {
            let artists = self.artists.lock().expect("lock");
            let states = self.states.lock().expect("lock");
            Ok(artists.iter().find(|a| a.summary.id == *id).map(|a| {
                a.albums
                    .iter()
                    .map(|album| {
                        let state = states
                            .iter()
                            .find(|(m, _)| *m == album.id)
                            .map_or(AlbumState::Wanted { import_error: None }, |(_, state)| {
                                state.clone()
                            });
                        (album.clone(), state)
                    })
                    .collect()
            }))
        }
    }

    impl LidarrMigrationStore for FakeArtistStore {
        async fn migrate_artist(
            &self,
            artist: &Artist,
            folders: &[(MusicBrainzId, String)],
        ) -> Result<(), Error> {
            self.insert_artist(artist).await?;
            let mut states = self.states.lock().expect("lock");
            for (id, _) in folders {
                if !states.iter().any(|(m, _)| m == id) {
                    states.push((id.clone(), AlbumState::InLibrary { needs_check: false }));
                }
            }
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct FakeLidarr {
        calls: Arc<AtomicUsize>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl LidarrSource for FakeLidarr {
        async fn artists(&self, _url: &str, api_key: &str) -> Result<Vec<LidarrArtist>, Error> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            match api_key {
                "refused-key" => return Err(Error::LidarrRefused),
                "broken-key" => return Err(Error::Lidarr),
                _ => {}
            }
            let album = |title: &str, id, path: &str| LidarrAlbum {
                title: title.to_owned(),
                id: Some(mbid(id)),
                files: vec![Some(path.to_owned())],
            };
            let artist = |name: &str, id, albums| LidarrArtist {
                name: name.to_owned(),
                id,
                albums,
            };
            Ok(vec![
                artist(
                    "Alpha Solo",
                    Some(mbid(31)),
                    vec![
                        album(
                            "Fourth Album",
                            44,
                            "/data/music/Alpha Solo/Fourth Album/01.flac",
                        ),
                        album("Live EP", 49, "/data/music/Alpha Solo/Live EP/01.flac"),
                    ],
                ),
                artist("No Id Artist", None, vec![]),
                artist(
                    "Unknown Artist",
                    Some(mbid(39)),
                    vec![album("X", 48, "/data/music/Unknown Artist/X/01.flac")],
                ),
            ])
        }
    }

    #[derive(Default)]
    struct FakeIndexer {
        movie_searches: Arc<AtomicUsize>,
    }

    impl Indexer for FakeIndexer {
        async fn search(&self, _: &EpisodeQuery<'_>) -> Result<Vec<Release>, Error> {
            std::future::pending().await
        }
        async fn search_movie(&self, _: &MovieQuery<'_>) -> Result<Vec<Release>, Error> {
            self.movie_searches.fetch_add(1, Ordering::SeqCst);
            std::future::pending().await
        }
        async fn search_album(&self, _: &AlbumQuery<'_>) -> Result<Vec<Release>, Error> {
            std::future::pending().await
        }
        async fn torrent(&self, _: &DownloadLink) -> Result<Torrent, Error> {
            std::future::pending().await
        }
    }

    #[derive(Clone, Copy)]
    struct NoWait;

    impl Pause for NoWait {
        fn pause(&self) -> impl Future<Output = ()> + Send {
            std::future::ready(())
        }
    }

    /// Knows only the torrent `known`, at 42%.
    struct FakeClient {
        known: InfoHash,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl TorrentClient for FakeClient {
        async fn add(&self, _: &Torrent) -> Result<(), AddError> {
            Ok(())
        }
        async fn progress(&self, hashes: &[InfoHash]) -> Result<Vec<(InfoHash, u8)>, Error> {
            Ok(hashes
                .iter()
                .filter(|h| **h == self.known)
                .map(|h| (h.clone(), 42))
                .collect())
        }
        async fn files(&self, _: &InfoHash) -> Result<Vec<DownloadedFile>, Error> {
            Ok(Vec::new())
        }
    }

    fn info_hash(n: u32) -> InfoHash {
        InfoHash::parse(&format!("{n:040x}")).expect("hash")
    }

    fn air(text: &str) -> AirDate {
        AirDate::parse(text).expect("date")
    }

    fn episode(season: u16, number: u16, title: &str, date: Option<&str>) -> Episode {
        Episode {
            season: SeasonNumber::new(season),
            number: EpisodeNumber::new(number),
            title: title.to_owned(),
            air_date: date.map(air),
        }
    }

    fn show(id: u32, title: &str, extras: Option<(&str, &str)>, episodes: Vec<Episode>) -> Show {
        Show {
            summary: ShowSummary {
                id: TmdbId::new(id).expect("id"),
                title: title.to_owned(),
                first_air_date: extras.map(|(date, _)| air(date)),
                poster_url: extras.map(|(_, poster)| poster.to_owned()),
                origin_country: None,
            },
            episodes,
        }
    }

    // Title order (3, 1, 2) differs from id order and from the subscribe order (1, 3, 2).
    fn catalogue() -> Vec<Show> {
        vec![
            show(
                1,
                "The Office",
                Some(("2005-03-24", "https://img/office.jpg")),
                vec![
                    episode(2, 1, "Season Two", None),
                    episode(1, 3, "Health Care", Some("1970-02-01")),
                    episode(0, 1, "Special", Some("1970-01-01")),
                    episode(1, 2, "Diversity Day", Some("1970-01-05")),
                    episode(1, 1, "Pilot", Some("1970-01-01")),
                ],
            ),
            show(2, "Zulu Office", None, vec![]),
            show(3, "Alpha Office", None, vec![]),
            show(
                4,
                "Beta Office",
                None,
                vec![
                    episode(1, 1, "One", Some("1970-01-01")),
                    episode(1, 2, "Two", Some("1970-01-01")),
                    episode(1, 3, "Three", Some("1970-01-01")),
                    episode(1, 4, "Four", Some("1970-01-01")),
                    episode(1, 5, "Five", Some("1970-02-01")),
                ],
            ),
        ]
    }

    fn movie(id: u32, title: &str, dates: [Option<&str>; 3], poster: Option<&str>) -> Movie {
        let [primary, digital, physical] = dates;
        Movie {
            summary: MovieSummary {
                id: TmdbId::new(id).expect("id"),
                title: title.to_owned(),
                release_date: primary.map(air),
                poster_url: poster.map(str::to_owned),
            },
            digital_release: digital.map(air),
            physical_release: physical.map(air),
        }
    }

    // Title order (12, 11) differs from id order (11, 12).
    fn movie_catalogue() -> Vec<Movie> {
        vec![
            movie(
                11,
                "Zulu Movie",
                [Some("2021-03-01"), Some("2021-06-01"), Some("2099-01-01")],
                Some("https://img/zulu.jpg"),
            ),
            movie(
                12,
                "Alpha Movie",
                [None, Some("2099-03-01"), Some("2098-01-01")],
                None,
            ),
        ]
    }

    // Id order (21, 22) differs from the search order (22, 21).
    fn people_catalogue() -> Vec<PersonSummary> {
        let tmdb = |n| TmdbId::new(n).expect("id");
        vec![
            PersonSummary {
                id: tmdb(22),
                name: "Zed Actor".to_owned(),
                profile_url: None,
                known_for: vec![],
            },
            PersonSummary {
                id: tmdb(21),
                name: "Stub Director".to_owned(),
                profile_url: Some("https://img/p.jpg".to_owned()),
                known_for: vec!["Zulu Movie".to_owned(), "Alpha Movie".to_owned()],
            },
        ]
    }

    // Movie 13 is unknown to the movie catalogue, so subscribing skips it.
    fn persons() -> Vec<Person> {
        let tmdb = |n| TmdbId::new(n).expect("id");
        let person = |id, name: &str, movies: &[u32]| Person {
            id: tmdb(id),
            name: name.to_owned(),
            profile_url: None,
            movies: movies.iter().copied().map(tmdb).collect(),
        };
        vec![
            person(21, "Stub Director", &[11, 12, 13]),
            person(22, "Zed Actor", &[11]),
        ]
    }

    fn mbid(n: u32) -> MusicBrainzId {
        MusicBrainzId::parse(&format!("00000000-0000-4000-8000-{n:012}")).expect("id")
    }

    fn artist_summary(n: u32, name: &str) -> ArtistSummary {
        ArtistSummary {
            id: mbid(n),
            name: name.to_owned(),
            kind: None,
            country: None,
            disambiguation: None,
        }
    }

    // Source order (32, 31) is neither name nor id order, and Artist 31's Album order is neither
    // title nor year order; Artist 30 is a merged id of 31.
    fn artist_catalogue() -> FakeMusic {
        let zulu = ArtistSummary {
            kind: Some("Group".to_owned()),
            country: CountryCode::parse("GB"),
            disambiguation: Some("UK rock band".to_owned()),
            ..artist_summary(32, "Zulu Band")
        };
        let alpha = Artist {
            summary: artist_summary(31, "Alpha Solo"),
            albums: vec![
                Album {
                    id: mbid(42),
                    title: "Zeta Album".to_owned(),
                    year: None,
                },
                Album {
                    id: mbid(41),
                    title: "First Album".to_owned(),
                    year: Some(2001),
                },
                Album {
                    id: mbid(43),
                    title: "Third Album".to_owned(),
                    year: Some(2003),
                },
                Album {
                    id: mbid(44),
                    title: "Fourth Album".to_owned(),
                    year: Some(2004),
                },
            ],
        };
        FakeMusic {
            found: vec![zulu.clone(), alpha.summary.clone()],
            artists: vec![
                (mbid(31), alpha.clone()),
                (
                    mbid(32),
                    Artist {
                        summary: zulu,
                        albums: vec![],
                    },
                ),
                (mbid(30), alpha),
            ],
            down: Arc::new(AtomicBool::new(false)),
        }
    }

    fn artist_store() -> FakeArtistStore {
        // Album 44 has no entry, so it is Wanted with no import error.
        let states = vec![
            (mbid(42), AlbumState::InLibrary { needs_check: true }),
            (
                mbid(41),
                AlbumState::Wanted {
                    import_error: Some("disk full".to_owned()),
                },
            ),
            (mbid(43), AlbumState::InLibrary { needs_check: false }),
        ];
        FakeArtistStore {
            states: Arc::new(Mutex::new(states)),
            ..FakeArtistStore::default()
        }
    }

    fn artists(
        down: &Arc<AtomicBool>,
        store: &FakeArtistStore,
    ) -> Arc<Artists<FakeMusic, FakeArtistStore>> {
        let music = FakeMusic {
            down: Arc::clone(down),
            ..artist_catalogue()
        };
        Arc::new(Artists::new(music, store.clone()))
    }

    struct Reply {
        status: StatusCode,
        headers: HeaderMap,
        body: String,
    }

    struct Fixture {
        app: Router,
        rows: Rows,
        shows: FakeShows,
        movies: FakeMovies,
        movie_searches: Arc<AtomicUsize>,
        metadata_down: Arc<AtomicBool>,
        sonarr_calls: Arc<AtomicUsize>,
        radarr_calls: Arc<AtomicUsize>,
        lidarr_calls: Arc<AtomicUsize>,
        folders: FakeFolders,
        web_dir: PathBuf,
        _dir: tempfile::TempDir,
    }

    static COUNTER: AtomicU8 = AtomicU8::new(0);

    fn sonarr_migration(
        shows: &FakeShows,
        metadata_down: &Arc<AtomicBool>,
        calls: &Arc<AtomicUsize>,
    ) -> SonarrMigration<FakeMetadata, FakeShows, FakeSonarr> {
        let metadata = FakeMetadata {
            shows: catalogue(),
            movies: Vec::new(),
            people: Vec::new(),
            persons: Vec::new(),
            down: Arc::clone(metadata_down),
        };
        let sonarr = FakeSonarr {
            calls: Arc::clone(calls),
        };
        SonarrMigration::new(metadata, shows.clone(), sonarr, PathBuf::from("/tv"))
    }

    fn radarr_migration(
        movies: &FakeMovies,
        metadata_down: &Arc<AtomicBool>,
        calls: &Arc<AtomicUsize>,
    ) -> RadarrMigration<FakeMetadata, FakeMovies, FakeRadarr> {
        let metadata = FakeMetadata {
            shows: Vec::new(),
            movies: movie_catalogue(),
            people: Vec::new(),
            persons: Vec::new(),
            down: Arc::clone(metadata_down),
        };
        let radarr = FakeRadarr {
            calls: Arc::clone(calls),
        };
        RadarrMigration::new(metadata, movies.clone(), radarr, PathBuf::from("/movies"))
    }

    fn lidarr_migration(
        store: &FakeArtistStore,
        metadata_down: &Arc<AtomicBool>,
        calls: &Arc<AtomicUsize>,
    ) -> LidarrMigration<FakeMusic, FakeArtistStore, FakeLidarr> {
        let music = FakeMusic {
            down: Arc::clone(metadata_down),
            ..artist_catalogue()
        };
        let lidarr = FakeLidarr {
            calls: Arc::clone(calls),
        };
        LidarrMigration::new(music, store.clone(), lidarr, PathBuf::from("/music"))
    }

    fn library_scan(
        shows: &FakeShows,
        metadata_down: &Arc<AtomicBool>,
        folders: &FakeFolders,
    ) -> LibraryScan<FakeMetadata, FakeShows, FakeFolders> {
        let metadata = FakeMetadata {
            shows: catalogue(),
            movies: Vec::new(),
            people: Vec::new(),
            persons: Vec::new(),
            down: Arc::clone(metadata_down),
        };
        let root = PathBuf::from("/scan-library");
        LibraryScan::new(metadata, shows.clone(), folders.clone(), root, || 1_000_000)
    }

    #[expect(clippy::too_many_lines, reason = "the fixture wires every fake once")]
    async fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let web_dir = dir.path().join("web");
        std::fs::create_dir_all(web_dir.join("assets")).expect("mkdir");
        std::fs::write(dir.path().join("secret.txt"), SENTINEL).expect("secret");
        std::fs::write(web_dir.join("index.html"), "<div id=\"app\">TEST</div>").expect("index");
        std::fs::write(web_dir.join("assets/app.js"), "APPJS").expect("js");
        let hash = hash_password("correct horse", &[7; 16]).expect("hash");
        let admin = Admin::new(Username::new("admin".into()).expect("username"), hash);
        let store = Fake::default();
        let alice = hash_password("alice pw", &[8; 16]).expect("hash");
        store
            .insert_user(&Username::new("alice".into()).expect("username"), &alice)
            .await
            .expect("seed alice");
        let rows = Arc::clone(&store.rows);
        let access_tokens = AccessTokens::new(
            store.clone(),
            |b| {
                b.fill(COUNTER.fetch_add(1, Ordering::Relaxed));
                Ok(())
            },
            || 1_000_000,
        );
        let auth = Auth::new(
            admin,
            store,
            |b| {
                b.fill(COUNTER.fetch_add(1, Ordering::Relaxed));
                Ok(())
            },
            || 1_000_000,
        );
        let shows = FakeShows::default();
        let metadata_down = Arc::new(AtomicBool::new(false));
        let metadata = FakeMetadata {
            shows: catalogue(),
            movies: Vec::new(),
            people: Vec::new(),
            persons: Vec::new(),
            down: Arc::clone(&metadata_down),
        };
        let movie_metadata = FakeMetadata {
            shows: Vec::new(),
            movies: movie_catalogue(),
            people: people_catalogue(),
            persons: persons(),
            down: Arc::clone(&metadata_down),
        };
        let fake_movies = FakeMovies::default();
        let movie_indexer = FakeIndexer::default();
        let movie_searches = Arc::clone(&movie_indexer.movie_searches);
        let movie_downloads = Arc::new(MovieDownloads::new(
            fake_movies.clone(),
            movie_indexer,
            FakeClient {
                known: info_hash(1),
            },
            ReleaseRules::default(),
            || 1_718_409_600,
        ));
        let movies = Movies::new(
            movie_metadata,
            fake_movies.clone(),
            Arc::clone(&movie_downloads),
            NoWait,
        );
        let downloads = Arc::new(Downloads::new(
            shows.clone(),
            FakeIndexer::default(),
            FakeClient {
                known: info_hash(1),
            },
            ReleaseRules::default(),
            || 1_000_000,
        ));
        let subscriptions =
            Subscriptions::new(metadata, shows.clone(), Arc::clone(&downloads), || {
                1_000_000
            });
        let watching = Watching::new(
            shows.clone(),
            FakeWatched::default(),
            Arc::clone(&downloads),
            || 1_000_000,
        );
        let sonarr_calls = Arc::default();
        let sonarr_migration = sonarr_migration(&shows, &metadata_down, &sonarr_calls);
        let radarr_calls = Arc::default();
        let radarr_migration = radarr_migration(&fake_movies, &metadata_down, &radarr_calls);
        let lidarr_calls = Arc::default();
        let artist_store = artist_store();
        let lidarr_migration = lidarr_migration(&artist_store, &metadata_down, &lidarr_calls);
        let folders = FakeFolders::default();
        let library_scan = library_scan(&shows, &metadata_down, &folders);
        Fixture {
            app: router(
                Arc::new(auth),
                Arc::new(access_tokens),
                Arc::new(subscriptions),
                Arc::new(movies),
                artists(&metadata_down, &artist_store),
                Arc::new(MovieWatching::new(
                    fake_movies.clone(),
                    FakeWatched::default(),
                    Arc::clone(&movie_downloads),
                    || 1_718_409_600,
                )),
                downloads,
                Arc::new(watching),
                Arc::new(sonarr_migration),
                Arc::new(radarr_migration),
                Arc::new(lidarr_migration),
                Arc::new(library_scan),
                &web_dir,
            ),
            rows,
            shows,
            movies: fake_movies,
            movie_searches,
            metadata_down,
            sonarr_calls,
            radarr_calls,
            lidarr_calls,
            folders,
            web_dir,
            _dir: dir,
        }
    }

    async fn send(
        app: &Router,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Reply {
        let mut builder = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = builder.body(Body::from(body.to_owned())).expect("request");
        let response = app.clone().oneshot(request).await.expect("response");
        let (parts, body) = response.into_parts();
        let body = to_bytes(body, usize::MAX).await.expect("body");
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: String::from_utf8_lossy(&body).into_owned(),
        }
    }

    const GOOD: &str = r#"{"username":"admin","password":"correct horse"}"#;
    const ALICE: &str = r#"{"username":"alice","password":"alice pw"}"#;

    async fn sign_in(fx: &Fixture) -> String {
        sign_in_with(fx, GOOD).await
    }

    async fn sign_in_with(fx: &Fixture, body: &str) -> String {
        let r = send(
            &fx.app,
            "POST",
            "/api/sign-in",
            &[("content-type", JSON)],
            body,
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let cookie = r.headers[SET_COOKIE].to_str().expect("ascii");
        let (pair, _) = cookie.split_once(';').expect("attributes");
        pair.to_owned()
    }

    fn set_cookies(r: &Reply) -> Vec<&str> {
        r.headers
            .get_all(SET_COOKIE)
            .iter()
            .map(|v| v.to_str().expect("ascii"))
            .collect()
    }

    fn cache_control(r: &Reply) -> Option<&str> {
        r.headers.get(CACHE_CONTROL).and_then(|v| v.to_str().ok())
    }

    fn rows(fx: &Fixture) -> usize {
        fx.rows.lock().expect("lock").len()
    }

    #[tokio::test]
    async fn sign_in_sets_one_valid_cookie() {
        let fx = fixture().await;
        let r = send(
            &fx.app,
            "POST",
            "/api/sign-in",
            &[("content-type", JSON)],
            GOOD,
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let cookies = set_cookies(&r);
        assert_eq!(cookies.len(), 1);
        let value = cookies[0]
            .strip_prefix("entertainarr_session=")
            .expect("name");
        let token = value.split(';').next().expect("token");
        assert!(
            token.len() == 64
                && token
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        for flag in ["HttpOnly", "SameSite=Lax", "Path=/", "Max-Age=2592000"] {
            assert!(cookies[0].contains(flag), "{flag}: {}", cookies[0]);
        }
        assert!(!cookies[0].contains("Secure"));
        let me = send(
            &fx.app,
            "GET",
            "/api/me",
            &[("cookie", &format!("entertainarr_session={token}"))],
            "",
        )
        .await;
        assert_eq!(me.status, StatusCode::OK);
        assert_eq!(me.body, r#"{"username":"admin","admin":true}"#);
    }

    #[tokio::test]
    async fn me_tells_admin_from_user() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let me = send(&fx.app, "GET", "/api/me", &[("cookie", &cookie)], "").await;
        assert_eq!(me.body, r#"{"username":"admin","admin":true}"#);
        let r = send(
            &fx.app,
            "POST",
            "/api/sign-in",
            &[("content-type", JSON)],
            r#"{"username":"  ALICE  ","password":"alice pw"}"#,
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let cookie = r.headers[SET_COOKIE].to_str().expect("ascii");
        let (pair, _) = cookie.split_once(';').expect("attributes");
        let me = send(&fx.app, "GET", "/api/me", &[("cookie", pair)], "").await;
        assert_eq!(me.body, r#"{"username":"alice","admin":false}"#);
    }

    #[tokio::test]
    async fn https_rule() {
        let cases = [
            (Some("https"), true),
            (Some("HTTPS"), true),
            (Some("https, http"), true),
            (Some("http"), false),
            (Some("http, https"), false),
            (None, false),
        ];
        for (proto, secure) in cases {
            let fx = fixture().await;
            let mut headers = vec![("content-type", JSON)];
            if let Some(p) = proto {
                headers.push(("x-forwarded-proto", p));
            }
            let r = send(&fx.app, "POST", "/api/sign-in", &headers, GOOD).await;
            assert_eq!(r.status, StatusCode::NO_CONTENT);
            assert_eq!(set_cookies(&r)[0].contains("; Secure"), secure, "{proto:?}");
        }
    }

    #[tokio::test]
    async fn wrong_credentials_change_nothing() {
        let fx = fixture().await;
        for body in [
            r#"{"username":"admin","password":"wrong"}"#,
            r#"{"username":"eve","password":"correct horse"}"#,
            r#"{"username":"   ","password":"alice pw"}"#,
            r#"{"username":"alice","password":"correct horse"}"#,
            r#"{"username":" admin ","password":"correct horse"}"#,
        ] {
            let r = send(
                &fx.app,
                "POST",
                "/api/sign-in",
                &[("content-type", JSON)],
                body,
            )
            .await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED);
            assert_eq!(r.body, r#"{"error":"wrong username or password"}"#);
            assert!(!r.headers.contains_key(SET_COOKIE));
            assert_eq!(rows(&fx), 0);
        }
    }

    #[tokio::test]
    async fn unauthenticated_method_matrix() {
        let fx = fixture().await;
        let methods = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];
        let api = [
            "/api/me",
            "/api/nope",
            "/api",
            "/api/",
            "/api/sign-in/extra",
            "/api/sign-out",
            "/api/users",
            "/api/access-tokens",
            "/api/access-tokens/1",
            "/api/shows",
            "/api/subscriptions",
            "/api/subscriptions/1",
            "/api/subscriptions/1/episodes",
            "/api/subscriptions/1/search",
            "/api/subscriptions/1/episodes/1/1/watched",
            "/api/subscriptions/1/seasons/1/watched",
            "/api/movies",
            "/api/movie-subscriptions",
            "/api/people",
            "/api/person-subscriptions",
            "/api/person-subscriptions/21",
            "/api/sonarr-migration",
            "/api/radarr-migration",
            "/api/lidarr-migration",
            "/api/library-scan",
            "/api/library-scan/shows",
            "/api/library-scan/preview",
        ];
        let pages = ["/", "/library", "/index.html"];
        for cookie in [None, Some("entertainarr_session=deadbeef")] {
            let headers: Vec<_> = cookie.map(|c| ("cookie", c)).into_iter().collect();
            for method in methods {
                for path in api {
                    let r = send(&fx.app, method, path, &headers, "").await;
                    assert_eq!(
                        r.status,
                        StatusCode::UNAUTHORIZED,
                        "{method} {path} {cookie:?}"
                    );
                }
                for path in pages {
                    let r = send(&fx.app, method, path, &headers, "").await;
                    assert_eq!(
                        r.status,
                        StatusCode::SEE_OTHER,
                        "{method} {path} {cookie:?}"
                    );
                    assert_eq!(r.headers[LOCATION], "/sign-in", "{method} {path}");
                }
            }
        }
    }

    #[tokio::test]
    async fn public_paths() {
        let fx = fixture().await;
        let page = send(&fx.app, "GET", "/sign-in", &[], "").await;
        assert_eq!(page.status, StatusCode::OK);
        assert!(page.body.contains("TEST"));
        let js = send(&fx.app, "GET", "/assets/app.js", &[], "").await;
        assert_eq!((js.status, js.body.as_str()), (StatusCode::OK, "APPJS"));
        for method in ["GET", "PUT", "DELETE"] {
            let r = send(&fx.app, method, "/api/sign-in", &[], "").await;
            assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
        }
    }

    #[tokio::test]
    async fn signed_in_flow_and_sign_out() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let auth = [("cookie", cookie.as_str())];
        let home = send(&fx.app, "GET", "/", &auth, "").await;
        assert_eq!(home.status, StatusCode::OK);
        assert!(home.body.contains("TEST"));
        let nope = send(&fx.app, "GET", "/api/nope", &auth, "").await;
        assert_eq!(nope.status, StatusCode::NOT_FOUND);
        assert!(!nope.body.contains("TEST"));
        let headers = [
            ("cookie", cookie.as_str()),
            ("content-type", JSON),
            ("x-forwarded-proto", "https"),
        ];
        let out = send(&fx.app, "POST", "/api/sign-out", &headers, "{}").await;
        assert_eq!(out.status, StatusCode::NO_CONTENT);
        assert_eq!(
            set_cookies(&out),
            ["entertainarr_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0; Secure"]
        );
        let me = send(&fx.app, "GET", "/api/me", &auth, "").await;
        assert_eq!(me.status, StatusCode::UNAUTHORIZED);
        assert_eq!(rows(&fx), 0);
    }

    #[tokio::test]
    async fn responses_are_not_cacheable_except_assets() {
        let fx = fixture().await;
        let want = Some("no-store");

        let r = send(&fx.app, "GET", "/api/me", &[], "").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        assert_eq!(cache_control(&r), want, "401 /api/me");
        let r = send(&fx.app, "GET", "/", &[], "").await;
        assert_eq!(r.status, StatusCode::SEE_OTHER);
        assert_eq!(cache_control(&r), want, "303 /");
        let r = send(&fx.app, "GET", "/sign-in", &[], "").await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(cache_control(&r), want, "/sign-in fallback");
        let r = send(
            &fx.app,
            "POST",
            "/api/sign-in",
            &[("content-type", JSON)],
            GOOD,
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        assert_eq!(cache_control(&r), want, "204 sign-in");

        let cookie = sign_in(&fx).await;
        let r = send(&fx.app, "GET", "/api/me", &[("cookie", &cookie)], "").await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(cache_control(&r), want, "signed-in /api/me");
        let r = send(&fx.app, "GET", "/", &[("cookie", &cookie)], "").await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(r.body.contains("TEST"));
        assert_eq!(cache_control(&r), want, "signed-in /");

        let r = send(&fx.app, "GET", "/assets/app.js", &[], "").await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(cache_control(&r), None, "assets stay cacheable");
    }

    #[tokio::test]
    async fn csrf_requires_json() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let unsafe_methods = ["POST", "PUT", "PATCH", "DELETE", "OPTIONS"];
        for path in [
            "/api/nope",
            "/api/sign-out",
            "/api/users",
            "/api/access-tokens",
        ] {
            for method in unsafe_methods {
                for content_type in [
                    Some("application/x-www-form-urlencoded"),
                    Some("text/plain"),
                    None,
                ] {
                    let mut headers = vec![("cookie", cookie.as_str())];
                    headers.extend(content_type.map(|c| ("content-type", c)));
                    let r = send(&fx.app, method, path, &headers, "x=1").await;
                    assert_eq!(
                        r.status,
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                        "{method} {path} {content_type:?}"
                    );
                }
            }
        }
        assert_eq!(rows(&fx), 1);
        let me = send(
            &fx.app,
            "GET",
            "/api/me",
            &[("cookie", cookie.as_str())],
            "",
        )
        .await;
        assert_eq!(me.status, StatusCode::OK);
        let json = [("cookie", cookie.as_str()), ("content-type", JSON)];
        for method in unsafe_methods {
            let r = send(&fx.app, method, "/api/nope", &json, "{}").await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{method} /api/nope");
        }
        for method in ["PUT", "PATCH", "DELETE", "OPTIONS"] {
            let r = send(&fx.app, method, "/api/sign-out", &json, "{}").await;
            assert_eq!(
                r.status,
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} /api/sign-out"
            );
        }
        let charset = [
            ("cookie", cookie.as_str()),
            ("content-type", "application/json; charset=utf-8"),
        ];
        let out = send(&fx.app, "POST", "/api/sign-out", &charset, "{}").await;
        assert_eq!(out.status, StatusCode::NO_CONTENT);
        let form = send(
            &fx.app,
            "POST",
            "/api/sign-in",
            &[("content-type", "application/x-www-form-urlencoded")],
            "username=admin&password=x",
        )
        .await;
        assert_eq!(form.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(!form.headers.contains_key(SET_COOKIE));
    }

    #[tokio::test]
    async fn subscription_changes_require_json() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let json = [("cookie", cookie.as_str()), ("content-type", JSON)];
        let r = send(
            &fx.app,
            "POST",
            "/api/subscriptions",
            &json,
            r#"{"tmdb_id":1}"#,
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED);
        for (method, path, body) in [
            ("POST", "/api/subscriptions", r#"{"tmdb_id":3}"#),
            ("POST", "/api/person-subscriptions", r#"{"tmdb_id":21}"#),
            ("DELETE", "/api/subscriptions/1", ""),
        ] {
            for content_type in [
                Some("application/x-www-form-urlencoded"),
                Some("text/plain"),
                None,
            ] {
                let mut headers = vec![("cookie", cookie.as_str())];
                headers.extend(content_type.map(|c| ("content-type", c)));
                let r = send(&fx.app, method, path, &headers, body).await;
                assert_eq!(
                    r.status,
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "{method} {path} {content_type:?}"
                );
                assert_eq!(
                    r.body, r#"{"error":"content type must be application/json"}"#,
                    "{method} {path} {content_type:?}"
                );
            }
        }
        let r = send(&fx.app, "GET", "/api/subscriptions", &json, "").await;
        assert_eq!(
            r.body,
            r#"[{"tmdb_id":1,"title":"The Office","first_air_year":2005,"poster_url":"https://img/office.jpg"}]"#
        );
    }

    fn raw_get(addr: std::net::SocketAddr, path: &str, cookie: Option<&str>) -> String {
        let mut stream = TcpStream::connect(addr).expect("connect");
        let cookie = cookie.map_or_else(String::new, |c| format!("Cookie: {c}\r\n"));
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: test\r\n{cookie}Connection: close\r\n\r\n"
        )
        .expect("write");
        let mut out = String::new();
        stream.read_to_string(&mut out).expect("read");
        assert!(out.starts_with("HTTP/1.1 "), "no response for {path}");
        out
    }

    #[tokio::test]
    async fn no_traversal() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let leaks = |body: &str| body.contains(SENTINEL) || body.contains("\"username\"");
        // Percent-encoded forms go straight to the router; http::Uri keeps them as written.
        let encoded = [
            "/%2e%2e/secret.txt",
            "/assets/%2e%2e/%2e%2e/secret.txt",
            "/assets/..%2f..%2fsecret.txt",
        ];
        for path in encoded {
            for headers in [vec![], vec![("cookie", cookie.as_str())]] {
                let r = send(&fx.app, "GET", path, &headers, "").await;
                assert!(!r.status.is_server_error(), "{path}");
                assert!(!leaks(&r.body), "{path}");
            }
        }
        // Raw `..` segments cannot be sent reliably through a Request; use a real socket.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = fx.app.clone();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let raw = [
            "/../secret.txt",
            "/assets/../../secret.txt",
            "/assets/../api/me",
        ];
        let web_dir = fx.web_dir.clone();
        let results = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            for path in raw {
                for cookie in [None, Some(cookie.as_str())] {
                    out.push((path, raw_get(addr, path, cookie)));
                }
            }
            out
        })
        .await
        .expect("join");
        assert!(web_dir.parent().expect("root").join("secret.txt").exists());
        assert_eq!(results.len(), 6);
        for (path, response) in results {
            assert!(!leaks(&response), "{path}: {response}");
        }
    }

    #[tokio::test]
    async fn admin_creates_and_lists_users() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = [("cookie", cookie.as_str()), ("content-type", JSON)];
        let body = r#"{"username":"  Bob  ","password":"bob pw"}"#;
        let r = send(&fx.app, "POST", "/api/users", &headers, body).await;
        assert_eq!(r.status, StatusCode::CREATED);
        assert_eq!(r.body, r#"{"id":2,"username":"Bob"}"#);
        let r = send(&fx.app, "GET", "/api/users", &headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.body,
            r#"[{"id":1,"username":"alice"},{"id":2,"username":"Bob"}]"#
        );
        sign_in_with(&fx, r#"{"username":"bob","password":"bob pw"}"#).await;
    }

    #[tokio::test]
    async fn refused_creations_get_a_status_and_message() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = [("cookie", cookie.as_str()), ("content-type", JSON)];
        for (body, status, message) in [
            (
                r#"{"username":" ADMIN ","password":"x"}"#,
                StatusCode::CONFLICT,
                "username already taken",
            ),
            (
                r#"{"username":"   ","password":"x"}"#,
                StatusCode::BAD_REQUEST,
                "username must not be empty",
            ),
            (
                r#"{"username":"carol","password":""}"#,
                StatusCode::BAD_REQUEST,
                "password must not be empty",
            ),
        ] {
            let r = send(&fx.app, "POST", "/api/users", &headers, body).await;
            assert_eq!(r.status, status, "{body}");
            assert_eq!(r.body, format!(r#"{{"error":"{message}"}}"#), "{body}");
        }
        let r = send(&fx.app, "GET", "/api/users", &headers, "").await;
        assert_eq!(r.body, r#"[{"id":1,"username":"alice"}]"#);
    }

    #[tokio::test]
    async fn removed_user_is_signed_out_immediately() {
        let fx = fixture().await;
        let admin = sign_in(&fx).await;
        let alice = sign_in_with(&fx, ALICE).await;
        let me = |cookie: &str| {
            let app = fx.app.clone();
            let cookie = cookie.to_owned();
            async move { send(&app, "GET", "/api/me", &[("cookie", &cookie)], "").await }
        };
        assert_eq!(me(&alice).await.status, StatusCode::OK);
        let headers = [("cookie", admin.as_str()), ("content-type", JSON)];
        let r = send(&fx.app, "DELETE", "/api/users/1", &headers, "").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        assert_eq!(me(&alice).await.status, StatusCode::UNAUTHORIZED);
        let r = send(
            &fx.app,
            "POST",
            "/api/sign-in",
            &[("content-type", JSON)],
            ALICE,
        )
        .await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn delete_unknown_user_is_404() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = [("cookie", cookie.as_str()), ("content-type", JSON)];
        let r = send(&fx.app, "DELETE", "/api/users/42", &headers, "").await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        assert_eq!(r.body, r#"{"error":"unknown user"}"#);
    }

    #[tokio::test]
    #[expect(clippy::too_many_lines, reason = "one row per refused request")]
    async fn user_gets_403_on_admin_apis() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let cookie = cookie.as_str();
        let new = r#"{"username":"carol","password":"x"}"#;
        let cases = [
            ("GET", "/api/users", vec![], ""),
            ("POST", "/api/users", vec![("content-type", JSON)], new),
            (
                "POST",
                "/api/users",
                vec![("content-type", JSON)],
                "not json",
            ),
            ("POST", "/api/users", vec![], "x=1"),
            ("GET", "/api/users/1", vec![], ""),
            ("DELETE", "/api/users/1", vec![("content-type", JSON)], ""),
            (
                "POST",
                "/api/radarr-migration",
                vec![("content-type", JSON)],
                RADARR_RUN,
            ),
            (
                "POST",
                "/api/radarr-migration",
                vec![("content-type", JSON)],
                "not json",
            ),
            (
                "POST",
                "/api/radarr-migration",
                vec![("content-type", JSON)],
                r#"{"url":1}"#,
            ),
            ("POST", "/api/radarr-migration", vec![], "x=1"),
            (
                "POST",
                "/api/lidarr-migration",
                vec![("content-type", JSON)],
                LIDARR_RUN,
            ),
            (
                "POST",
                "/api/lidarr-migration",
                vec![("content-type", JSON)],
                "not json",
            ),
            (
                "POST",
                "/api/lidarr-migration",
                vec![("content-type", JSON)],
                r#"{"url":1}"#,
            ),
            ("POST", "/api/lidarr-migration", vec![], "x=1"),
            (
                "POST",
                "/api/library-scan",
                vec![("content-type", JSON)],
                "{}",
            ),
            ("POST", "/api/library-scan", vec![], "x=1"),
            (
                "POST",
                "/api/library-scan/shows",
                vec![("content-type", JSON)],
                CONFIRM,
            ),
            (
                "POST",
                "/api/library-scan/shows",
                vec![("content-type", JSON)],
                "not json",
            ),
            ("POST", "/api/library-scan/shows", vec![], "x=1"),
            (
                "POST",
                "/api/library-scan/preview",
                vec![("content-type", JSON)],
                PREVIEW,
            ),
            (
                "POST",
                "/api/library-scan/other",
                vec![("content-type", JSON)],
                "{}",
            ),
        ];
        for (method, path, extra, body) in cases {
            let mut headers = vec![("cookie", cookie)];
            headers.extend(extra);
            let r = send(&fx.app, method, path, &headers, body).await;
            let calls = fx.folders.calls.load(Ordering::Relaxed);
            assert_eq!(calls, 0, "{method} {path} {body}");
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {path} {body}");
            assert_eq!(
                r.body, r#"{"error":"only the Admin may do this"}"#,
                "{method} {path} {body}"
            );
            let calls = fx.radarr_calls.load(Ordering::Relaxed);
            assert_eq!(calls, 0, "{method} {path} {body}");
            let calls = fx.lidarr_calls.load(Ordering::Relaxed);
            assert_eq!(calls, 0, "{method} {path} {body}");
        }
    }

    #[tokio::test]
    async fn users_page_is_forbidden_to_a_user_but_still_serves_the_app() {
        let fx = fixture().await;
        let alice = sign_in_with(&fx, ALICE).await;
        let admin = sign_in(&fx).await;
        let app = "<div id=\"app\">TEST</div>";
        let r = send(&fx.app, "GET", "/users", &[("cookie", &alice)], "").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(r.body, app);
        assert_eq!(cache_control(&r), Some("no-store"));
        let r = send(&fx.app, "GET", "/users", &[("cookie", &admin)], "").await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.body, app);
    }

    const SONARR_RUN: &str =
        r#"{"url":"http://sonarr:8989","api_key":"sonarr-key","from":"/data/tv","to":"/tv"}"#;

    #[tokio::test]
    async fn admin_migration_reports_each_list() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        let r = send(
            &fx.app,
            "POST",
            "/api/sonarr-migration",
            &headers,
            SONARR_RUN,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.body,
            r#"{"migrated":1,"not_migrated":[{"title":"Elsewhere","reason":"outside_library"},{"title":"Unknown Show","reason":"no_tmdb_show"}],"unmatched":[{"title":"The Office","episodes":[{"season":1,"number":9}]}]}"#
        );
        let cookie_header = [("cookie", cookie.as_str())];
        let r = send(&fx.app, "GET", "/api/subscriptions", &cookie_header, "").await;
        assert_eq!(r.body, format!("[{OFFICE}]"));
        let r = send(
            &fx.app,
            "GET",
            "/api/subscriptions/1/episodes",
            &cookie_header,
            "",
        )
        .await;
        assert!(
            r.body.starts_with(
                r#"[{"season":1,"number":1,"title":"Pilot","air_date":"1970-01-01","status":"library","#
            ),
            "{}",
            r.body
        );
        assert!(
            r.body
                .contains(r#""title":"Diversity Day","air_date":"1970-01-05","status":"wanted""#),
            "{}",
            r.body
        );
    }

    #[tokio::test]
    async fn user_cannot_run_the_migration() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let body = r#"{"url":"http://sonarr:8989","api_key":"sonarr-key"}"#;
        let r = send(
            &fx.app,
            "POST",
            "/api/sonarr-migration",
            &json_headers(&cookie),
            body,
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(r.body, r#"{"error":"only the Admin may do this"}"#);
        assert_eq!(fx.sonarr_calls.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn migration_errors_map_to_statuses() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        let rows = [
            (
                r#"{"url":"http://sonarr:8989","api_key":"sonarr-key","from":"/data/tv"}"#,
                StatusCode::BAD_REQUEST,
                "a path mapping needs two absolute paths without ..",
            ),
            (
                r#"{"url":"http://sonarr:8989","api_key":"refused-key"}"#,
                StatusCode::BAD_REQUEST,
                "sonarr refused the API key",
            ),
            (
                r#"{"url":" ","api_key":"sonarr-key"}"#,
                StatusCode::BAD_REQUEST,
                "sonarr needs an http(s) URL with a host and an API key",
            ),
            (
                r#"{"url":"http://sonarr:8989","api_key":"broken-key"}"#,
                StatusCode::BAD_GATEWAY,
                "sonarr failed",
            ),
        ];
        for (body, status, message) in rows {
            let r = send(&fx.app, "POST", "/api/sonarr-migration", &headers, body).await;
            assert_eq!(r.status, status, "{body}");
            assert_eq!(r.body, format!(r#"{{"error":"{message}"}}"#), "{body}");
        }
        fx.metadata_down.store(true, Ordering::Relaxed);
        let r = send(
            &fx.app,
            "POST",
            "/api/sonarr-migration",
            &headers,
            SONARR_RUN,
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert_eq!(r.body, r#"{"error":"metadata source failed"}"#);
    }

    #[tokio::test]
    async fn migration_needs_json() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = [("cookie", cookie.as_str())];
        let r = send(
            &fx.app,
            "POST",
            "/api/sonarr-migration",
            &headers,
            "url=http://sonarr:8989&api_key=sonarr-key",
        )
        .await;
        assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let r = send(
            &fx.app,
            "GET",
            "/api/sonarr-migration?url=http://sonarr:8989&api_key=sonarr-key",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(fx.sonarr_calls.load(Ordering::Relaxed), 0);
    }

    const RADARR_RUN: &str = r#"{"url":"http://radarr:7878","api_key":"radarr-key","from":"/data/movies","to":"/movies"}"#;

    #[tokio::test]
    async fn admin_radarr_migration_reports_the_movies_not_migrated() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        let r = send(
            &fx.app,
            "POST",
            "/api/radarr-migration",
            &headers,
            RADARR_RUN,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.body,
            r#"{"migrated":1,"not_migrated":[{"title":"No Id","reason":"no_tmdb_movie"},{"title":"Unknown Movie","reason":"no_tmdb_movie"}]}"#
        );
        let cookie_header = [("cookie", cookie.as_str())];
        let r = send(
            &fx.app,
            "GET",
            "/api/movie-subscriptions",
            &cookie_header,
            "",
        )
        .await;
        assert_eq!(
            r.body,
            r#"[{"tmdb_id":11,"title":"Zulu Movie","year":2021,"poster_url":"https://img/zulu.jpg","released":true,"in_library":true,"download":null,"watched":false}]"#
        );
    }

    #[tokio::test]
    async fn radarr_migration_errors_map_to_statuses() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        let rows = [
            (
                r#"{"url":"http://radarr:7878","api_key":"radarr-key","from":"/data/movies"}"#,
                StatusCode::BAD_REQUEST,
                "a path mapping needs two absolute paths without ..",
            ),
            (
                r#"{"url":"http://radarr:7878","api_key":"refused-key"}"#,
                StatusCode::BAD_REQUEST,
                "radarr refused the API key",
            ),
            (
                r#"{"url":" ","api_key":"radarr-key"}"#,
                StatusCode::BAD_REQUEST,
                "radarr needs an http(s) URL with a host and an API key",
            ),
            (
                r#"{"url":"http://radarr:7878","api_key":"broken-key"}"#,
                StatusCode::BAD_GATEWAY,
                "radarr failed",
            ),
        ];
        for (body, status, message) in rows {
            let r = send(&fx.app, "POST", "/api/radarr-migration", &headers, body).await;
            assert_eq!(r.status, status, "{body}");
            assert_eq!(r.body, format!(r#"{{"error":"{message}"}}"#), "{body}");
        }
        fx.metadata_down.store(true, Ordering::Relaxed);
        let r = send(
            &fx.app,
            "POST",
            "/api/radarr-migration",
            &headers,
            RADARR_RUN,
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert_eq!(r.body, r#"{"error":"metadata source failed"}"#);
    }

    #[tokio::test]
    async fn radarr_migration_needs_json() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = [("cookie", cookie.as_str())];
        let r = send(
            &fx.app,
            "POST",
            "/api/radarr-migration",
            &headers,
            "url=http://radarr:7878&api_key=radarr-key",
        )
        .await;
        assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let r = send(
            &fx.app,
            "GET",
            "/api/radarr-migration?url=http://radarr:7878&api_key=radarr-key",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
        let r = send(
            &fx.app,
            "POST",
            "/api/radarr-migration?url=http://radarr:7878&api_key=radarr-key",
            &json_headers(&cookie),
            "{}",
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    const LIDARR_RUN: &str =
        r#"{"url":"http://lidarr:8686","api_key":"lidarr-key","from":"/data/music","to":"/music"}"#;

    #[tokio::test]
    async fn admin_lidarr_migration_reports_what_it_did_not_migrate() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        let r = send(
            &fx.app,
            "POST",
            "/api/lidarr-migration",
            &headers,
            LIDARR_RUN,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.body,
            r#"{"migrated":1,"not_migrated":[{"title":"No Id Artist","reason":"no_musicbrainz_artist"},{"title":"Unknown Artist","reason":"no_musicbrainz_artist"}],"unmatched":[{"title":"Alpha Solo","albums":["Live EP"]}]}"#
        );
        let cookie_header = [("cookie", cookie.as_str())];
        let path = "/api/artist-subscriptions/00000000-0000-4000-8000-000000000031/albums";
        let r = send(&fx.app, "GET", path, &cookie_header, "").await;
        assert_eq!(r.status, StatusCode::OK);
        assert!(
            r.body
                .contains(r#""title":"Fourth Album","year":2004,"in_library":true"#),
            "{}",
            r.body
        );
    }

    #[tokio::test]
    async fn lidarr_migration_errors_map_to_statuses() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        let rows = [
            (
                r#"{"url":"http://lidarr:8686","api_key":"lidarr-key","from":"/data/music"}"#,
                StatusCode::BAD_REQUEST,
                "a path mapping needs two absolute paths without ..",
            ),
            (
                r#"{"url":"http://lidarr:8686","api_key":"refused-key"}"#,
                StatusCode::BAD_REQUEST,
                "lidarr refused the API key",
            ),
            (
                r#"{"url":" ","api_key":"lidarr-key"}"#,
                StatusCode::BAD_REQUEST,
                "lidarr needs an http(s) URL with a host and an API key",
            ),
            (
                r#"{"url":"http://lidarr:8686","api_key":"broken-key"}"#,
                StatusCode::BAD_GATEWAY,
                "lidarr failed",
            ),
        ];
        for (body, status, message) in rows {
            let r = send(&fx.app, "POST", "/api/lidarr-migration", &headers, body).await;
            assert_eq!(r.status, status, "{body}");
            assert_eq!(r.body, format!(r#"{{"error":"{message}"}}"#), "{body}");
        }
        fx.metadata_down.store(true, Ordering::Relaxed);
        let r = send(
            &fx.app,
            "POST",
            "/api/lidarr-migration",
            &headers,
            LIDARR_RUN,
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert_eq!(r.body, r#"{"error":"metadata source failed"}"#);
    }

    #[tokio::test]
    async fn lidarr_migration_needs_json() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = [("cookie", cookie.as_str())];
        let r = send(
            &fx.app,
            "POST",
            "/api/lidarr-migration",
            &headers,
            "url=http://lidarr:8686&api_key=lidarr-key",
        )
        .await;
        assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let r = send(
            &fx.app,
            "GET",
            "/api/lidarr-migration?url=http://lidarr:8686&api_key=lidarr-key",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(fx.lidarr_calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn artist_without_a_musicbrainz_artist_is_reported_by_its_reason() {
        let bodies = not_migrated_bodies(vec![(
            "Mystery".to_owned(),
            NotMigrated::NoMusicBrainzArtist,
        )]);
        let reasons: Vec<_> = bodies.iter().map(|b| b.reason).collect();
        assert_eq!(reasons, ["no_musicbrainz_artist"]);
    }

    // The inherent const shadows the trait's only when the form is Debug.
    #[test]
    fn migration_form_has_no_debug() {
        struct Probe<T>(T);
        trait NotDebug {
            const DEBUG: bool = false;
        }
        impl<T> NotDebug for Probe<T> {}
        impl<T: std::fmt::Debug> Probe<T> {
            #[expect(dead_code, reason = "read only if the form ever derives Debug")]
            const DEBUG: bool = true;
        }
        const { assert!(!Probe::<MigrationForm>::DEBUG) };
    }

    async fn scan(fx: &Fixture) -> Reply {
        let cookie = sign_in(fx).await;
        let headers = json_headers(&cookie);
        send(&fx.app, "POST", "/api/library-scan", &headers, "").await
    }

    // The Office wants new Episodes only, Beta Office everything with 1x3 in the Library.
    async fn subscribe_for_scan(fx: &Fixture) {
        for show in catalogue()
            .into_iter()
            .filter(|s| [1, 4].contains(&s.summary.id.get()))
        {
            fx.shows.insert_show(&show).await.expect("insert");
        }
        let office = TmdbId::new(1).expect("id");
        let from = WantedEpisodes::AiringFrom(air("1970-02-01"));
        fx.shows
            .set_wanted_episodes(office, from)
            .await
            .expect("choice");
        fx.shows.mark_in_library(4, 1, 3);
    }

    /// The stored Shows, their choices and the number of saves.
    fn stored(fx: &Fixture) -> (Stored, BTreeMap<u32, AirDate>, usize) {
        (
            fx.shows.rows.lock().expect("lock").clone(),
            fx.shows.wanted_from.lock().expect("lock").clone(),
            fx.shows.saves.load(Ordering::Relaxed),
        )
    }

    #[tokio::test]
    async fn a_scan_answers_each_folder_and_saves_nothing() {
        let fx = fixture().await;
        subscribe_for_scan(&fx).await;
        let mut beta = folder(
            "beta",
            Some(4),
            &[
                "Beta - S01E01.mkv",
                "Beta - S01E01.mp4",
                "Beta - S01E03 - Four.mkv",
                "Beta - S01E09.mkv",
                "extras/Beta - S00E01.mkv",
                "trailer.mkv",
                "notes.txt",
            ],
        );
        let bad_file = OsString::from_vec(b"Beta - S01E02\xff.mkv".to_vec());
        beta.1
            .as_mut()
            .expect("readable")
            .files
            .push(bad_file.into());
        let mut bad_name = folder("bad", None, &[]);
        bad_name.0 = OsString::from_vec(b"bad\xff".to_vec());
        *fx.folders.folders.lock().expect("lock") = vec![
            folder("zulu_b", Some(2), &["S01E01.mkv"]),
            folder("zulu_a", Some(2), &[]),
            folder("unknown", None, &["S01E01.mkv"]),
            ("locked".into(), Err(ScanRefusal::FolderUnreadable)),
            beta,
            bad_name,
            folder("alpha", Some(3), &[]),
            folder("The Office (2005)", None, &["S01E01.mkv", "S01E02.mkv"]),
        ];
        let before = stored(&fx);

        let r = scan(&fx).await;

        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let beta_show =
            r#"{"tmdb_id":4,"title":"Beta Office","first_air_year":null,"poster_url":null}"#;
        let lines = [
            r#"{"path":"Beta - S01E01.mp4","reason":"extra","episodes":[{"season":1,"number":1}],"more":0}"#,
            "{\"path\":\"Beta - S01E02\u{fffd}.mkv\",\"reason\":\"bad_name\",\"episodes\":[],\"more\":0}",
            r#"{"path":"Beta - S01E09.mkv","reason":"not_on_tmdb","episodes":[{"season":1,"number":9}],"more":0}"#,
            r#"{"path":"extras/Beta - S00E01.mkv","reason":"special","episodes":[],"more":0}"#,
            r#"{"path":"trailer.mkv","reason":"no_number","episodes":[],"more":0}"#,
        ];
        let listed = lines.join(",");
        let four = r#"{"path":"Beta - S01E03 - Four.mkv","reason":"other_title","episodes":[{"season":1,"number":3}],"more":0}"#;
        let mut rejected = lines.to_vec();
        rejected.insert(2, four);
        let answers = format!(
            r#"{{"accepted":{{"episodes_to_add":2,"listed":[{listed}]}},"rejected":{{"episodes_to_add":1,"listed":[{}]}}}}"#,
            rejected.join(",")
        );
        let suggested = r#"{"path":"Beta - S01E03 - Four.mkv","number":{"season":1,"number":3},"on_tmdb":true,"suggested":{"season":1,"number":4}}"#;
        let matched = |name: &str, files: u8, show: &str, choice: &str, add: u8, listed: &str| {
            let (suggested, answers) = if name == "beta" {
                (suggested, answers.as_str())
            } else {
                ("", "null")
            };
            format!(
                r#"{{"folder":"{name}","files":{files},"match":{{"show":{show},"new_episodes_only":{choice},"episodes_to_add":{add},"listed":[{listed}],"suggested":[{suggested}],"answers":{answers}}},"to_check":null}}"#
            )
        };
        let to_check = |name: &str, files: &str, reason: &str| {
            format!(
                r#"{{"folder":"{name}","files":{files},"match":null,"to_check":{{"reason":"{reason}"}}}}"#
            )
        };
        let zulu_unknown = r#"{"path":"S01E01.mkv","reason":"not_on_tmdb","episodes":[{"season":1,"number":1}],"more":0}"#;
        let folders = [
            matched("The Office (2005)", 2, OFFICE, "true", 2, ""),
            matched("alpha", 0, ALPHA, "null", 0, ""),
            to_check("bad\u{fffd}", "0", "bad_name"),
            matched("beta", 7, beta_show, "false", 1, &listed),
            to_check("locked", "null", "unreadable"),
            to_check("unknown", "1", "no_match"),
            matched("zulu_a", 0, ZULU, "null", 0, ""),
            matched("zulu_b", 1, ZULU, "null", 0, zulu_unknown),
        ]
        .join(",");
        assert_eq!(r.body, format!(r#"{{"folders":[{folders}]}}"#));
        assert_eq!(stored(&fx), before);
    }

    #[tokio::test]
    async fn a_scan_counts_the_missing_numbers_it_does_not_list() {
        let fx = fixture().await;
        *fx.folders.folders.lock().expect("lock") =
            vec![folder("beta", Some(4), &["Beta - S02E01-E25.mkv"])];

        let r = scan(&fx).await;

        let body: serde_json::Value = serde_json::from_str(&r.body).expect("json");
        let file = &body["folders"][0]["match"]["listed"][0];
        assert_eq!(file["more"], 5, "{}", r.body);
        assert_eq!(file["episodes"].as_array().map(Vec::len), Some(20));
    }

    #[tokio::test]
    async fn scan_refusals_are_conflicts_with_a_reason() {
        let fx = fixture().await;
        for (refusal, reason) in [
            (ScanRefusal::LibraryMissing, "missing"),
            (ScanRefusal::LibraryEmpty, "empty"),
            (ScanRefusal::LibraryUnreadable, "unreadable"),
            (ScanRefusal::FolderMissing, "folder_missing"),
            (ScanRefusal::FolderUnreadable, "folder_unreadable"),
            (ScanRefusal::FewerFiles, "fewer_files"),
            (ScanRefusal::MatchChanged, "match_changed"),
            (ScanRefusal::NotSubscribed, "not_subscribed"),
            (ScanRefusal::SuggestionsNotShown, "reload_page"),
        ] {
            *fx.folders.refusal.lock().expect("lock") = Some(refusal);
            let r = scan(&fx).await;
            assert_eq!(r.status, StatusCode::CONFLICT, "{reason}");
            let body = format!(r#"{{"error":"{refusal}","reason":"{reason}"}}"#);
            assert_eq!(r.body, body, "{reason}");
        }
    }

    #[tokio::test]
    async fn a_failing_metadata_source_gives_no_partial_scan() {
        let fx = fixture().await;
        *fx.folders.folders.lock().expect("lock") =
            vec![folder("unknown", None, &[]), folder("alpha", Some(3), &[])];
        fx.metadata_down.store(true, Ordering::Relaxed);

        let r = scan(&fx).await;

        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert_eq!(r.body, r#"{"error":"metadata source failed"}"#);
    }

    const CONFIRM: &str =
        r#"{"folder":"The Office (2005)","files":2,"tmdb_id":1,"new_episodes_only":true}"#;

    fn office_folder(fx: &Fixture) {
        *fx.folders.folders.lock().expect("lock") = vec![folder(
            "The Office (2005)",
            None,
            &["S01E01.mkv", "S01E02.mkv"],
        )];
    }

    async fn confirm(fx: &Fixture, body: &str) -> Reply {
        let cookie = sign_in(fx).await;
        let headers = json_headers(&cookie);
        send(&fx.app, "POST", "/api/library-scan/shows", &headers, body).await
    }

    fn in_library(fx: &Fixture, id: u32) -> Vec<(u16, u16)> {
        let rows = fx.shows.rows.lock().expect("lock");
        rows.iter()
            .filter(|(show, _)| show.id.get() == id)
            .flat_map(|(_, episodes)| episodes)
            .filter(|(_, in_library)| *in_library)
            .map(|(e, _)| (e.season.get(), e.number.get()))
            .collect()
    }

    #[tokio::test]
    async fn confirm_saves_the_show_with_its_choice() {
        for (choice, from) in [(true, Some(air("1970-01-12"))), (false, None)] {
            let fx = fixture().await;
            office_folder(&fx);
            let body = CONFIRM.replace("true", &choice.to_string());

            let r = confirm(&fx, &body).await;

            let answer =
                format!(r#"{{"episodes_added":2,"new_episodes_only":{choice},"undecided":0}}"#);
            assert_eq!(r.body, answer);
            assert_eq!(r.status, StatusCode::OK);
            assert_eq!(in_library(&fx, 1), [(1, 1), (1, 2)], "{choice}");
            let (_, wanted_from, saves) = stored(&fx);
            assert_eq!(wanted_from.get(&1).copied(), from, "{choice}");
            assert_eq!(saves, 1, "{choice}");
        }
    }

    // Beta Office is subscribed to everything and has 1x3 in the Library.
    #[tokio::test]
    async fn confirm_keeps_the_choice_of_a_subscribed_show() {
        for choice in [
            "",
            r#","new_episodes_only":null"#,
            r#","new_episodes_only":true"#,
        ] {
            let fx = fixture().await;
            subscribe_for_scan(&fx).await;
            *fx.folders.folders.lock().expect("lock") = vec![folder(
                "beta",
                Some(4),
                &["Beta - S01E01.mkv", "Beta - S01E03.mkv"],
            )];
            let body = format!(r#"{{"folder":"beta","files":2,"tmdb_id":4{choice}}}"#);

            let r = confirm(&fx, &body).await;

            assert_eq!(
                r.body, r#"{"episodes_added":1,"new_episodes_only":false,"undecided":0}"#,
                "{choice}"
            );
            assert_eq!(in_library(&fx, 4), [(1, 1), (1, 3)], "{choice}");
            let (rows, wanted_from, _) = stored(&fx);
            assert!(!wanted_from.contains_key(&4), "{choice}");

            let r = confirm(&fx, &body).await;

            assert_eq!(
                r.body, r#"{"episodes_added":0,"new_episodes_only":false,"undecided":0}"#,
                "{choice}"
            );
            let (rows_again, wanted_again, _) = stored(&fx);
            assert_eq!((rows_again, wanted_again), (rows, wanted_from), "{choice}");
        }
    }

    #[tokio::test]
    async fn only_a_picked_show_is_saved_for_a_folder_it_does_not_match() {
        for picked in ["", r#","picked":false"#, r#","picked":true"#] {
            let fx = fixture().await;
            office_folder(&fx);
            let other = format!(r#""tmdb_id":4{picked}"#);

            let r = confirm(&fx, &CONFIRM.replace(r#""tmdb_id":1"#, &other)).await;

            if picked.ends_with("true") {
                assert_eq!(
                    r.body,
                    r#"{"episodes_added":2,"new_episodes_only":true,"undecided":0}"#
                );
                assert_eq!(r.status, StatusCode::OK);
                assert_eq!(in_library(&fx, 4), [(1, 1), (1, 2)]);
                assert_eq!(in_library(&fx, 1), []);
            } else {
                assert_eq!(r.status, StatusCode::CONFLICT, "{picked} {}", r.body);
                assert!(r.body.contains("match_changed"), "{}", r.body);
                assert_eq!(stored(&fx).2, 0, "{picked}");
            }
        }
    }

    #[tokio::test]
    async fn confirm_refuses_what_the_scan_did_not_show() {
        let fx = fixture().await;
        office_folder(&fx);
        for (body, reason, message) in [
            (
                CONFIRM.replace(r#""files":2"#, r#""files":3"#),
                "fewer_files",
                "the Show folder has fewer files than at the scan",
            ),
            (
                CONFIRM.replace(r#""tmdb_id":1"#, r#""tmdb_id":4"#),
                "match_changed",
                "the Show folder no longer matches this Show",
            ),
            (
                CONFIRM.replace(r#","new_episodes_only":true"#, ""),
                "not_subscribed",
                "the Show is no longer subscribed to",
            ),
        ] {
            let r = confirm(&fx, &body).await;

            assert_eq!(r.status, StatusCode::CONFLICT, "{reason}");
            let answer = format!(r#"{{"error":"{message}","reason":"{reason}"}}"#);
            assert_eq!(r.body, answer);
        }
        assert_eq!(stored(&fx), (Vec::new(), BTreeMap::new(), 0));
    }

    #[tokio::test]
    async fn confirm_refuses_a_missing_folder_an_unknown_show_and_a_failing_source() {
        let fx = fixture().await;
        office_folder(&fx);

        let r = confirm(&fx, &CONFIRM.replace("The Office (2005)", "../library")).await;
        assert_eq!(r.status, StatusCode::CONFLICT);
        assert_eq!(
            r.body,
            r#"{"error":"the Show folder is missing","reason":"folder_missing"}"#
        );

        let r = confirm(&fx, &CONFIRM.replace(r#""tmdb_id":1"#, r#""tmdb_id":0"#)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        assert_eq!(r.body, r#"{"error":"unknown Show"}"#);

        let unknown = r#""tmdb_id":999,"picked":true"#;
        let r = confirm(&fx, &CONFIRM.replace(r#""tmdb_id":1"#, unknown)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
        assert_eq!(r.body, r#"{"error":"unknown Show"}"#);

        fx.metadata_down.store(true, Ordering::Relaxed);
        let r = confirm(&fx, CONFIRM).await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert_eq!(r.body, r#"{"error":"metadata source failed"}"#);
        assert_eq!(stored(&fx).2, 0);
    }

    #[tokio::test]
    async fn confirm_refuses_paths_files_and_large_bodies() {
        let fx = fixture().await;
        office_folder(&fx);
        let extra = |field: &str| CONFIRM.replace('}', &format!(",{field}}}"));
        let padded = |len: usize| CONFIRM.to_owned() + &" ".repeat(len - CONFIRM.len());
        let suggestion = r#""suggestions":[{"path":"a","number":{"season":1,"number":1},"on_tmdb":true,"suggested":{"season":1,"number":2}}]"#;
        for (body, status) in [
            (extra(r#""path":"/tv""#), StatusCode::UNPROCESSABLE_ENTITY),
            (extra(r#""episodes":[]"#), StatusCode::UNPROCESSABLE_ENTITY),
            (
                CONFIRM.replace(r#""files":2"#, r#""files":["S01E01.mkv"]"#),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (extra(r#""picked":"yes""#), StatusCode::UNPROCESSABLE_ENTITY),
            (
                extra(r#""accept_suggestions":"yes""#),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            ("not json".to_owned(), StatusCode::BAD_REQUEST),
            (
                extra(&suggestion.replace(r#""on_tmdb""#, r#""episode":1,"on_tmdb""#)),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                extra(&suggestion.replace(r#""season":1"#, r#""episode":1,"season":1"#)),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (padded(2 * 1024 * 1024 + 1), StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let r = confirm(&fx, &body).await;
            assert_eq!(r.status, status, "{}", body.trim_end());
        }
        assert_eq!(stored(&fx).2, 0);

        let r = confirm(&fx, &padded(100 * 1024)).await;

        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    #[tokio::test]
    async fn a_save_applies_the_answer_to_the_suggested_files() {
        for (sent, answer, added, undecided, library) in [
            (true, "", 1, 1, &[(1, 1)][..]),
            (true, r#","accept_suggestions":null"#, 1, 1, &[(1, 1)]),
            (
                true,
                r#","accept_suggestions":true"#,
                2,
                0,
                &[(1, 1), (1, 4)],
            ),
            (
                true,
                r#","accept_suggestions":false"#,
                2,
                0,
                &[(1, 1), (1, 3)],
            ),
            (false, "", 0, 0, &[]),
        ] {
            let fx = fixture().await;
            *fx.folders.folders.lock().expect("lock") = vec![folder(
                "beta",
                Some(4),
                &["Beta - S01E01.mkv", "Beta - S01E03 - Four.mkv"],
            )];
            let scanned = scan(&fx).await;
            let scanned: serde_json::Value = serde_json::from_str(&scanned.body).expect("json");
            let suggested = &scanned["folders"][0]["match"]["suggested"];
            let field = if sent {
                format!(r#","suggestions":{suggested}{answer}"#)
            } else {
                String::new()
            };
            let body = format!(
                r#"{{"folder":"beta","files":2,"tmdb_id":4,"new_episodes_only":false{field}}}"#
            );

            let r = confirm(&fx, &body).await;

            if sent {
                let expected = format!(
                    r#"{{"episodes_added":{added},"new_episodes_only":false,"undecided":{undecided}}}"#
                );
                assert_eq!(r.body, expected, "{answer}");
                assert_eq!(r.status, StatusCode::OK);
                assert_eq!(in_library(&fx, 4), library, "{answer}");
            } else {
                assert_eq!(
                    r.body,
                    r#"{"error":"the request does not say which suggested Episodes were shown; reload the page","reason":"reload_page"}"#
                );
                assert_eq!(r.status, StatusCode::CONFLICT);
                assert_eq!(stored(&fx).2, 0);
            }
        }
    }

    const PREVIEW: &str = r#"{"tmdb_id":4,"folders":[{"folder":"beta","files":1}]}"#;

    async fn preview(fx: &Fixture, body: &str) -> Reply {
        let cookie = sign_in(fx).await;
        let headers = json_headers(&cookie);
        send(&fx.app, "POST", "/api/library-scan/preview", &headers, body).await
    }

    #[tokio::test]
    async fn a_preview_answers_each_folder_in_request_order_and_saves_nothing() {
        let fx = fixture().await;
        subscribe_for_scan(&fx).await;
        *fx.folders.folders.lock().expect("lock") = vec![
            folder("gamma", None, &["trailer.mkv"]),
            folder("zeta", None, &["S01E01.mkv"]),
        ];
        let before = stored(&fx);
        let body =
            r#"{"tmdb_id":4,"folders":[{"folder":"zeta","files":1},{"folder":"gamma","files":1}]}"#;

        let r = preview(&fx, body).await;

        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let show = r#"{"tmdb_id":4,"title":"Beta Office","first_air_year":null,"poster_url":null}"#;
        let row = |name: &str, add: u8, listed: &str| {
            format!(
                r#"{{"folder":"{name}","files":1,"match":{{"show":{show},"new_episodes_only":false,"episodes_to_add":{add},"listed":[{listed}],"suggested":[],"answers":null}},"to_check":null}}"#
            )
        };
        let trailer = r#"{"path":"trailer.mkv","reason":"no_number","episodes":[],"more":0}"#;
        let rows = [row("zeta", 1, ""), row("gamma", 0, trailer)].join(",");
        assert_eq!(r.body, format!(r#"{{"folders":[{rows}]}}"#));
        assert_eq!(stored(&fx), before);
    }

    #[tokio::test]
    async fn a_refused_preview_names_only_the_folder_at_fault() {
        let fx = fixture().await;
        let body =
            r#"{"tmdb_id":4,"folders":[{"folder":"good","files":1},{"folder":"bad","files":2}]}"#;
        let one_file = folder("bad", None, &["S01E02.mkv"]).1;
        let (mut answers, mut expected) = (Vec::new(), Vec::new());
        for (bad, reason, message, named) in [
            (None, "folder_missing", "the Show folder is missing", true),
            (
                Some(Err(ScanRefusal::FolderUnreadable)),
                "folder_unreadable",
                "the Show folder cannot be read",
                true,
            ),
            (
                Some(one_file),
                "fewer_files",
                "the Show folder has fewer files than at the scan",
                true,
            ),
            (
                Some(Err(ScanRefusal::LibraryMissing)),
                "missing",
                "the TV Library folder is missing",
                false,
            ),
            (
                Some(Err(ScanRefusal::LibraryUnreadable)),
                "unreadable",
                "the TV Library folder cannot be read",
                false,
            ),
        ] {
            let mut folders = vec![folder("good", None, &["S01E01.mkv"])];
            folders.extend(bad.map(|bad| ("bad".into(), bad)));
            *fx.folders.folders.lock().expect("lock") = folders;

            let r = preview(&fx, body).await;

            answers.push((r.status, r.body));
            let named = if named { r#","folder":"bad""# } else { "" };
            let answer = format!(r#"{{"error":"{message}","reason":"{reason}"{named}}}"#);
            expected.push((StatusCode::CONFLICT, answer));
        }
        assert_eq!(answers, expected);
    }

    #[tokio::test]
    async fn a_preview_refuses_an_unknown_show_unknown_fields_and_a_failing_source() {
        let fx = fixture().await;
        *fx.folders.folders.lock().expect("lock") = vec![folder("beta", None, &["S01E01.mkv"])];

        let mut answers = Vec::new();
        for id in ["999", "0"] {
            let r = preview(&fx, &PREVIEW.replace(":4,", &format!(":{id},"))).await;
            answers.push((r.status, r.body));
        }
        fx.metadata_down.store(true, Ordering::Relaxed);
        let r = preview(&fx, PREVIEW).await;
        answers.push((r.status, r.body));
        fx.metadata_down.store(false, Ordering::Relaxed);
        let unknown = (
            StatusCode::NOT_FOUND,
            r#"{"error":"unknown Show"}"#.to_owned(),
        );
        let down = r#"{"error":"metadata source failed"}"#.to_owned();
        let down = (StatusCode::BAD_GATEWAY, down);
        assert_eq!(answers, [unknown.clone(), unknown, down]);

        let extra_at_top = PREVIEW.replace("]}", r#"],"path":"/tv"}"#);
        let extra_in_folder = PREVIEW.replace("}]", r#","path":"/tv"}]"#);
        for body in [extra_at_top, extra_in_folder] {
            let r = preview(&fx, &body).await;
            assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        }
        let r = preview(&fx, PREVIEW).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    const OFFICE: &str = r#"{"tmdb_id":1,"title":"The Office","first_air_year":2005,"poster_url":"https://img/office.jpg"}"#;
    const ALPHA: &str =
        r#"{"tmdb_id":3,"title":"Alpha Office","first_air_year":null,"poster_url":null}"#;
    const ZULU: &str =
        r#"{"tmdb_id":2,"title":"Zulu Office","first_air_year":null,"poster_url":null}"#;

    fn json_headers(cookie: &str) -> [(&str, &str); 2] {
        [("cookie", cookie), ("content-type", JSON)]
    }

    async fn subscribe_to(fx: &Fixture, headers: &[(&str, &str)], id: u32) -> Reply {
        let body = format!(r#"{{"tmdb_id":{id}}}"#);
        send(&fx.app, "POST", "/api/subscriptions", headers, &body).await
    }

    #[tokio::test]
    async fn user_searches_subscribes_lists_and_unsubscribes() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);

        let r = send(&fx.app, "GET", "/api/shows?query=%20%20", &headers, "").await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(r.body, r#"{"error":"search must not be empty"}"#);
        let r = send(&fx.app, "GET", "/api/shows", &headers, "").await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        let r = send(
            &fx.app,
            "GET",
            "/api/shows?query=%20office%20",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.body, format!("[{OFFICE},{ALPHA}]"));
        let r = send(&fx.app, "GET", "/api/shows?query=nothing", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "[]"));

        let r = subscribe_to(&fx, &headers, 1).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::CREATED, ""));
        let r = subscribe_to(&fx, &headers, 1).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, ""));
        for id in [3, 2] {
            assert_eq!(
                subscribe_to(&fx, &headers, id).await.status,
                StatusCode::CREATED
            );
        }
        let r = send(&fx.app, "GET", "/api/subscriptions", &headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.body, format!("[{ALPHA},{OFFICE},{ZULU}]"));

        fx.shows.mark_in_library(1, 1, 1);
        let r = send(
            &fx.app,
            "GET",
            "/api/subscriptions/1/episodes",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.body,
            concat!(
                r#"[{"season":1,"number":1,"title":"Pilot","air_date":"1970-01-01","status":"library","download":null,"watched":false,"next":true},"#,
                r#"{"season":1,"number":2,"title":"Diversity Day","air_date":"1970-01-05","status":"wanted","download":{"state":"searching"},"watched":false,"next":false},"#,
                r#"{"season":1,"number":3,"title":"Health Care","air_date":"1970-02-01","status":"not_aired","download":null,"watched":false,"next":false},"#,
                r#"{"season":2,"number":1,"title":"Season Two","air_date":null,"status":"not_aired","download":null,"watched":false,"next":false}]"#,
            )
        );

        let r = send(&fx.app, "DELETE", "/api/subscriptions/1", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        let r = send(&fx.app, "DELETE", "/api/subscriptions/1", &headers, "").await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        let r = send(
            &fx.app,
            "GET",
            "/api/subscriptions/1/episodes",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        let r = send(&fx.app, "GET", "/api/subscriptions", &headers, "").await;
        assert_eq!(r.body, format!("[{ALPHA},{ZULU}]"));
    }

    #[tokio::test]
    async fn admin_may_subscribe() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        assert_eq!(
            subscribe_to(&fx, &headers, 1).await.status,
            StatusCode::CREATED
        );
        let r = send(&fx.app, "GET", "/api/subscriptions", &headers, "").await;
        assert_eq!(r.body, format!("[{OFFICE}]"));
    }

    #[tokio::test]
    async fn unknown_or_zero_show_is_404_and_bad_ids_are_400() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let unknown = r#"{"error":"unknown Show"}"#;
        for id in [0, 99] {
            let r = subscribe_to(&fx, &headers, id).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "subscribe {id}");
            assert_eq!(r.body, unknown, "subscribe {id}");
            for (method, path) in [
                ("DELETE", format!("/api/subscriptions/{id}")),
                ("GET", format!("/api/subscriptions/{id}/episodes")),
            ] {
                let r = send(&fx.app, method, &path, &headers, "").await;
                assert_eq!(r.status, StatusCode::NOT_FOUND, "{method} {path}");
                assert_eq!(r.body, unknown, "{method} {path}");
            }
        }
        for path in [
            "/api/subscriptions/abc/episodes",
            "/api/subscriptions/-1/episodes",
        ] {
            let r = send(&fx.app, "GET", path, &headers, "").await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{path}");
        }
    }

    async fn episodes_body(fx: &Fixture, headers: &[(&str, &str)], id: u32) -> String {
        let path = format!("/api/subscriptions/{id}/episodes");
        let r = send(&fx.app, "GET", &path, headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        r.body
    }

    #[tokio::test]
    async fn subscribing_starts_a_search() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = subscribe_to(&fx, &headers, 1).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::CREATED, ""));
        assert_eq!(
            episodes_body(&fx, &headers, 1).await,
            concat!(
                r#"[{"season":1,"number":1,"title":"Pilot","air_date":"1970-01-01","status":"wanted","download":{"state":"searching"},"watched":false,"next":true},"#,
                r#"{"season":1,"number":2,"title":"Diversity Day","air_date":"1970-01-05","status":"wanted","download":{"state":"searching"},"watched":false,"next":false},"#,
                r#"{"season":1,"number":3,"title":"Health Care","air_date":"1970-02-01","status":"not_aired","download":null,"watched":false,"next":false},"#,
                r#"{"season":2,"number":1,"title":"Season Two","air_date":null,"status":"not_aired","download":null,"watched":false,"next":false}]"#,
            )
        );
    }

    /// Stores catalogue Show `index` as subscribed, without the search a subscribe starts.
    fn seed_show(fx: &Fixture, index: usize) {
        let show = catalogue().remove(index);
        let mut episodes: Vec<_> = show
            .episodes
            .into_iter()
            .filter(|e| e.season.get() != 0)
            .map(|e| (e, false))
            .collect();
        episodes.sort_by_key(|(e, _)| (e.season, e.number));
        fx.shows
            .rows
            .lock()
            .expect("lock")
            .push((show.summary, episodes));
    }

    #[tokio::test]
    async fn search_now_answers_202_and_marks_wanted_episodes_searching() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_show(&fx, 0);
        let r = send(&fx.app, "POST", "/api/subscriptions/1/search", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::ACCEPTED, ""));
        assert_eq!(
            episodes_body(&fx, &headers, 1).await,
            concat!(
                r#"[{"season":1,"number":1,"title":"Pilot","air_date":"1970-01-01","status":"wanted","download":{"state":"searching"},"watched":false,"next":true},"#,
                r#"{"season":1,"number":2,"title":"Diversity Day","air_date":"1970-01-05","status":"wanted","download":{"state":"searching"},"watched":false,"next":false},"#,
                r#"{"season":1,"number":3,"title":"Health Care","air_date":"1970-02-01","status":"not_aired","download":null,"watched":false,"next":false},"#,
                r#"{"season":2,"number":1,"title":"Season Two","air_date":null,"status":"not_aired","download":null,"watched":false,"next":false}]"#,
            )
        );
    }

    #[tokio::test]
    async fn search_now_rejects_unknown_show_bad_id_and_missing_json_type() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let json = json_headers(&cookie);
        let plain = [("cookie", cookie.as_str())];
        let unknown = r#"{"error":"unknown Show"}"#;
        for (path, headers, status, body) in [
            ("99", &json[..], StatusCode::NOT_FOUND, Some(unknown)),
            ("0", &json[..], StatusCode::NOT_FOUND, Some(unknown)),
            ("abc", &json[..], StatusCode::BAD_REQUEST, None),
            ("1", &plain[..], StatusCode::UNSUPPORTED_MEDIA_TYPE, None),
        ] {
            let uri = format!("/api/subscriptions/{path}/search");
            let r = send(&fx.app, "POST", &uri, headers, "").await;
            assert_eq!(r.status, status, "{uri}");
            if let Some(body) = body {
                assert_eq!(r.body, body, "{uri}");
            }
        }
    }

    /// The status of each row of an Episode list body.
    fn statuses(body: &str) -> Vec<&str> {
        body.split(r#""status":""#)
            .skip(1)
            .map(|row| row.split('"').next().expect("status"))
            .collect()
    }

    async fn choice(fx: &Fixture, headers: &[(&str, &str)]) -> String {
        let r = put_or_delete(fx, "GET", headers, "1/new-episodes-only").await;
        assert_eq!(r.status, StatusCode::OK);
        r.body
    }

    #[tokio::test]
    async fn a_user_switches_a_show_to_new_episodes_only_and_back() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_show(&fx, 0);
        assert_eq!(choice(&fx, &headers).await, r#"{"wanted_from":null}"#);
        let r = put_or_delete(&fx, "PUT", &headers, "1/new-episodes-only").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        assert_eq!(
            choice(&fx, &headers).await,
            r#"{"wanted_from":"1970-01-12"}"#
        );
        let left_out = ["left_out", "left_out", "not_aired", "not_aired"];
        assert_eq!(statuses(&episodes_body(&fx, &headers, 1).await), left_out);

        let r = send(&fx.app, "POST", "/api/subscriptions/1/search", &headers, "").await;
        assert_eq!(r.status, StatusCode::ACCEPTED);

        let r = put_or_delete(&fx, "DELETE", &headers, "1/new-episodes-only").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        assert_eq!(choice(&fx, &headers).await, r#"{"wanted_from":null}"#);
        let body = episodes_body(&fx, &headers, 1).await;
        assert_eq!(
            statuses(&body),
            ["wanted", "wanted", "not_aired", "not_aired"]
        );
        assert!(!body.contains("searching"), "{body}");
    }

    #[tokio::test]
    async fn a_left_out_episode_lists_its_sent_download() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_show(&fx, 0);
        let sent = LastSearch {
            at: 5,
            outcome: SearchOutcome::Sent(info_hash(1)),
            import_error: None,
        };
        fx.shows.seed_search(1, 1, 1, sent);
        let r = put_or_delete(&fx, "PUT", &headers, "1/new-episodes-only").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let body = episodes_body(&fx, &headers, 1).await;
        let first = body.split("},{").next().expect("first");
        assert!(
            first.ends_with(
                r#""status":"left_out","download":{"state":"downloading","progress":42},"watched":false,"next":true"#
            ),
            "{first}"
        );
    }

    #[tokio::test]
    async fn new_episodes_only_rejects_unknown_show_bad_id_missing_json_type_and_signed_out() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let json = json_headers(&cookie);
        let plain = [("cookie", cookie.as_str())];
        let signed_out = [("content-type", JSON)];
        seed_show(&fx, 0);
        let unknown = Some(r#"{"error":"unknown Show"}"#);
        for (methods, id, headers, status, body) in [
            (&["GET", "PUT", "DELETE"][..], "99", &json[..], 404, unknown),
            (&["GET", "PUT", "DELETE"], "0", &json[..], 404, unknown),
            (&["GET", "PUT", "DELETE"], "abc", &json[..], 400, None),
            (&["PUT", "DELETE"], "1", &plain[..], 415, None),
            (&["GET", "PUT", "DELETE"], "1", &signed_out[..], 401, None),
        ] {
            for method in methods {
                let path = format!("{id}/new-episodes-only");
                let r = put_or_delete(&fx, method, headers, &path).await;
                assert_eq!(r.status.as_u16(), status, "{method} {path}");
                if let Some(body) = body {
                    assert_eq!(r.body, body, "{method} {path}");
                }
            }
        }
        assert_eq!(choice(&fx, &json).await, r#"{"wanted_from":null}"#);
    }

    #[tokio::test]
    async fn episode_list_carries_each_download_state() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_show(&fx, 3);
        let at = |outcome| LastSearch {
            at: 5,
            outcome,
            import_error: None,
        };
        fx.shows
            .seed_search(4, 1, 1, at(SearchOutcome::Sent(info_hash(1))));
        fx.shows
            .seed_search(4, 1, 2, at(SearchOutcome::Sent(info_hash(2))));
        fx.shows.seed_search(4, 1, 3, at(SearchOutcome::NotFound));
        fx.shows.seed_search(4, 1, 4, at(SearchOutcome::Failed));
        assert_eq!(
            episodes_body(&fx, &headers, 4).await,
            concat!(
                r#"[{"season":1,"number":1,"title":"One","air_date":"1970-01-01","status":"wanted","download":{"state":"downloading","progress":42},"watched":false,"next":true},"#,
                r#"{"season":1,"number":2,"title":"Two","air_date":"1970-01-01","status":"wanted","download":{"state":"downloading","progress":null},"watched":false,"next":false},"#,
                r#"{"season":1,"number":3,"title":"Three","air_date":"1970-01-01","status":"wanted","download":{"state":"not_found","searched_at":5},"watched":false,"next":false},"#,
                r#"{"season":1,"number":4,"title":"Four","air_date":"1970-01-01","status":"wanted","download":{"state":"failed","searched_at":5},"watched":false,"next":false},"#,
                r#"{"season":1,"number":5,"title":"Five","air_date":"1970-02-01","status":"not_aired","download":null,"watched":false,"next":false}]"#,
            )
        );
    }

    #[tokio::test]
    async fn episode_list_carries_an_import_failure() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_show(&fx, 3);
        let error = "could not copy into the Library: Input/output error (os error 5)";
        fx.shows.seed_search(
            4,
            1,
            1,
            LastSearch {
                at: 5,
                outcome: SearchOutcome::Sent(info_hash(1)),
                import_error: Some(error.to_owned()),
            },
        );
        let body = episodes_body(&fx, &headers, 4).await;
        let first = body.split("},{").next().expect("first");
        assert_eq!(
            first,
            format!(
                r#"[{{"season":1,"number":1,"title":"One","air_date":"1970-01-01","status":"wanted","download":{{"state":"import_failed","error":"{error}"}},"watched":false,"next":true"#
            )
        );
    }

    /// `"<watched>/<next>"` of each row of an Episode list body.
    fn marks(body: &str) -> Vec<String> {
        body.split(r#""watched":"#)
            .skip(1)
            .map(|row| {
                let (watched, rest) = row.split_once(r#","next":"#).expect("next");
                let (next, _) = rest.split_once('}').expect("end");
                format!("{watched}/{next}")
            })
            .collect()
    }

    async fn marks_of(fx: &Fixture, headers: &[(&str, &str)], id: u32) -> Vec<String> {
        marks(&episodes_body(fx, headers, id).await)
    }

    async fn put_or_delete(
        fx: &Fixture,
        method: &str,
        headers: &[(&str, &str)],
        path: &str,
    ) -> Reply {
        send(
            &fx.app,
            method,
            &format!("/api/subscriptions/{path}"),
            headers,
            "",
        )
        .await
    }

    #[tokio::test]
    async fn a_user_marks_and_undoes_an_episode() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_show(&fx, 3);
        let r = put_or_delete(&fx, "PUT", &headers, "4/episodes/1/2/watched").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        assert_eq!(
            marks_of(&fx, &headers, 4).await,
            [
                "false/false",
                "true/false",
                "false/true",
                "false/false",
                "false/false"
            ]
        );
        let r = put_or_delete(&fx, "DELETE", &headers, "4/episodes/1/2/watched").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        assert_eq!(
            marks_of(&fx, &headers, 4).await,
            [
                "false/true",
                "false/false",
                "false/false",
                "false/false",
                "false/false"
            ]
        );
    }

    #[tokio::test]
    async fn another_user_does_not_see_the_marks() {
        let fx = fixture().await;
        let admin = sign_in(&fx).await;
        let body = r#"{"username":"bob","password":"bob pw"}"#;
        let r = send(&fx.app, "POST", "/api/users", &json_headers(&admin), body).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let alice = sign_in_with(&fx, ALICE).await;
        let alice = json_headers(&alice);
        let bob = sign_in_with(&fx, body).await;
        let bob = json_headers(&bob);
        seed_show(&fx, 3);
        let r = put_or_delete(&fx, "PUT", &alice, "4/episodes/1/2/watched").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        assert_eq!(
            marks_of(&fx, &bob, 4).await,
            [
                "false/true",
                "false/false",
                "false/false",
                "false/false",
                "false/false"
            ]
        );
        let r = put_or_delete(&fx, "PUT", &bob, "4/episodes/1/3/watched").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        assert_eq!(
            marks_of(&fx, &bob, 4).await,
            [
                "false/false",
                "false/false",
                "true/false",
                "false/true",
                "false/false"
            ]
        );
        assert_eq!(
            marks_of(&fx, &alice, 4).await,
            [
                "false/false",
                "true/false",
                "false/true",
                "false/false",
                "false/false"
            ]
        );
    }

    #[tokio::test]
    async fn a_user_marks_and_unmarks_a_season() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_show(&fx, 0);
        fx.shows.mark_in_library(1, 2, 1);
        let r = put_or_delete(&fx, "PUT", &headers, "1/seasons/1/watched").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        assert_eq!(
            marks_of(&fx, &headers, 1).await,
            ["true/false", "true/false", "false/false", "false/true"]
        );
        let r = put_or_delete(&fx, "DELETE", &headers, "1/seasons/1/watched").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        assert_eq!(
            marks_of(&fx, &headers, 1).await,
            ["false/true", "false/false", "false/false", "false/false"]
        );
        let r = put_or_delete(&fx, "PUT", &headers, "1/seasons/2/watched").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        assert_eq!(
            marks_of(&fx, &headers, 1).await,
            ["false/false", "false/false", "false/false", "true/false"]
        );
        let r = put_or_delete(&fx, "DELETE", &headers, "1/seasons/2/watched").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        assert_eq!(
            marks_of(&fx, &headers, 1).await,
            ["false/true", "false/false", "false/false", "false/false"]
        );
    }

    #[tokio::test]
    async fn watched_writes_map_errors_to_statuses() {
        use StatusCode as S;
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_show(&fx, 3);
        let not_markable = r#"{"error":"cannot be marked as Watched"}"#;
        let no_episode = r#"{"error":"unknown Episode"}"#;
        let no_show = r#"{"error":"unknown Show"}"#;
        for (method, path, status, body) in [
            (
                "PUT",
                "4/episodes/1/5/watched",
                S::CONFLICT,
                Some(not_markable),
            ),
            (
                "PUT",
                "4/episodes/9/9/watched",
                S::NOT_FOUND,
                Some(no_episode),
            ),
            (
                "PUT",
                "99/episodes/1/1/watched",
                S::NOT_FOUND,
                Some(no_show),
            ),
            ("PUT", "0/episodes/1/1/watched", S::NOT_FOUND, Some(no_show)),
            (
                "DELETE",
                "99/episodes/1/1/watched",
                S::NOT_FOUND,
                Some(no_show),
            ),
            ("PUT", "99/seasons/1/watched", S::NOT_FOUND, Some(no_show)),
            (
                "DELETE",
                "99/seasons/1/watched",
                S::NOT_FOUND,
                Some(no_show),
            ),
            ("DELETE", "0/seasons/1/watched", S::NOT_FOUND, Some(no_show)),
            ("PUT", "4/episodes/x/1/watched", S::BAD_REQUEST, None),
            ("PUT", "4/seasons/x/watched", S::BAD_REQUEST, None),
            ("DELETE", "4/episodes/9/9/watched", S::NO_CONTENT, Some("")),
            ("DELETE", "4/seasons/9/watched", S::NO_CONTENT, Some("")),
            ("PUT", "4/seasons/9/watched", S::NO_CONTENT, Some("")),
        ] {
            let r = put_or_delete(&fx, method, &headers, path).await;
            assert_eq!(r.status, status, "{method} {path}");
            if let Some(body) = body {
                assert_eq!(r.body, body, "{method} {path}");
            }
        }
    }

    #[tokio::test]
    async fn the_admin_cannot_write_watched_marks_and_writes_need_json() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let admin = sign_in(&fx).await;
        let admin = json_headers(&admin);
        seed_show(&fx, 3);
        let not_a_user = r#"{"error":"only a User has Watched marks"}"#;
        for (method, path) in [
            ("PUT", "4/episodes/1/1/watched"),
            ("DELETE", "4/episodes/1/1/watched"),
            ("PUT", "4/seasons/1/watched"),
            ("DELETE", "4/seasons/1/watched"),
        ] {
            let r = put_or_delete(&fx, method, &admin, path).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "admin {method} {path}");
            assert_eq!(r.body, not_a_user, "admin {method} {path}");
            let plain = [("cookie", cookie.as_str())];
            let r = put_or_delete(&fx, method, &plain, path).await;
            assert_eq!(
                r.status,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{method} {path}"
            );
        }
        assert_eq!(marks_of(&fx, &admin, 4).await, ["false/false"; 5]);
        assert_eq!(
            marks_of(&fx, &headers, 4).await,
            [
                "false/true",
                "false/false",
                "false/false",
                "false/false",
                "false/false"
            ]
        );
    }

    #[tokio::test]
    async fn a_library_episode_without_an_air_date_is_markable() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_show(&fx, 0);
        fx.shows.mark_in_library(1, 2, 1);
        let r = put_or_delete(&fx, "PUT", &headers, "1/episodes/2/1/watched").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        assert_eq!(
            marks_of(&fx, &headers, 1).await,
            ["false/false", "false/false", "false/false", "true/false"]
        );
    }

    #[tokio::test]
    async fn metadata_failure_is_502() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        fx.metadata_down.store(true, Ordering::Relaxed);
        let down = r#"{"error":"metadata source failed"}"#;
        let r = send(&fx.app, "GET", "/api/shows?query=office", &headers, "").await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert_eq!(r.body, down);
        let r = subscribe_to(&fx, &headers, 1).await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert_eq!(r.body, down);
    }

    const ZULU_MOVIE: &str =
        r#"{"tmdb_id":11,"title":"Zulu Movie","year":2021,"poster_url":"https://img/zulu.jpg"}"#;

    async fn subscribe_to_movie_id(fx: &Fixture, headers: &[(&str, &str)], id: u32) -> Reply {
        let body = format!(r#"{{"tmdb_id":{id}}}"#);
        send(&fx.app, "POST", "/api/movie-subscriptions", headers, &body).await
    }

    #[tokio::test]
    async fn movie_search_lists_title_year_and_poster() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = send(
            &fx.app,
            "GET",
            "/api/movies?query=%20movie%20",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        let alpha = r#"{"tmdb_id":12,"title":"Alpha Movie","year":null,"poster_url":null}"#;
        assert_eq!(r.body, format!("[{ZULU_MOVIE},{alpha}]"));
        let r = send(&fx.app, "GET", "/api/movies?query=nothing", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "[]"));
    }

    #[tokio::test]
    async fn blank_movie_search_is_400() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let r = send(
            &fx.app,
            "GET",
            "/api/movies?query=%20%20",
            &json_headers(&cookie),
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(r.body, r#"{"error":"search must not be empty"}"#);
    }

    #[tokio::test]
    async fn subscribing_a_movie_twice_is_201_then_200_and_lists_it_once() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = subscribe_to_movie_id(&fx, &headers, 11).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = subscribe_to_movie_id(&fx, &headers, 11).await;
        assert_eq!(r.status, StatusCode::OK);
        let r = send(&fx.app, "GET", "/api/movie-subscriptions", &headers, "").await;
        assert_eq!(r.body.matches("\"tmdb_id\":11").count(), 1, "{}", r.body);
    }

    #[tokio::test]
    async fn subscribing_an_unknown_movie_is_404() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        for id in [99, 0] {
            let r = subscribe_to_movie_id(&fx, &headers, id).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}");
            assert_eq!(r.body, r#"{"error":"unknown Movie"}"#, "{id}");
        }
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    fn seed_movies(fx: &Fixture) {
        fx.movies
            .rows
            .lock()
            .expect("lock")
            .extend(movie_catalogue());
    }

    #[tokio::test]
    async fn subscribing_to_a_released_movie_shows_it_searching() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = subscribe_to_movie_id(&fx, &headers, 11).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = send(&fx.app, "GET", "/api/movie-subscriptions", &headers, "").await;
        let zulu = ZULU_MOVIE.replace(
            '}',
            r#","released":true,"in_library":false,"download":{"state":"searching"},"watched":false}"#,
        );
        assert!(r.body.contains(&zulu), "{}", r.body);
        settle().await;
        assert_eq!(fx.movie_searches.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn subscribing_to_an_unreleased_movie_shows_no_download() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = subscribe_to_movie_id(&fx, &headers, 12).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = send(&fx.app, "GET", "/api/movie-subscriptions", &headers, "").await;
        let alpha = r#"{"tmdb_id":12,"title":"Alpha Movie","year":2098,"poster_url":null,"released":false,"in_library":false,"download":null,"watched":false}"#;
        assert_eq!(r.body, format!("[{alpha}]"));
        settle().await;
        assert_eq!(fx.movie_searches.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn movie_list_says_released_and_falls_back_to_the_earlier_release_year() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_movies(&fx);
        let r = send(&fx.app, "GET", "/api/movie-subscriptions", &headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        let alpha = r#"{"tmdb_id":12,"title":"Alpha Movie","year":2098,"poster_url":null,"released":false,"in_library":false,"download":null,"watched":false}"#;
        let zulu = ZULU_MOVIE.replace(
            '}',
            r#","released":true,"in_library":false,"download":null,"watched":false}"#,
        );
        assert_eq!(r.body, format!("[{alpha},{zulu}]"));
    }

    #[tokio::test]
    async fn movie_list_reports_an_imported_movie_in_the_library() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_movies(&fx);
        let tmdb = |n| TmdbId::new(n).expect("id");
        *fx.movies.searches.lock().expect("lock") = vec![(
            tmdb(11),
            LastSearch {
                at: 7,
                outcome: SearchOutcome::Sent(info_hash(1)),
                import_error: None,
            },
        )];
        *fx.movies.library.lock().expect("lock") = vec![tmdb(11)];
        let r = send(&fx.app, "GET", "/api/movie-subscriptions", &headers, "").await;
        let alpha = r#"{"tmdb_id":12,"title":"Alpha Movie","year":2098,"poster_url":null,"released":false,"in_library":false,"download":null,"watched":false}"#;
        let zulu = ZULU_MOVIE.replace(
            '}',
            r#","released":true,"in_library":true,"download":null,"watched":false}"#,
        );
        assert_eq!(r.body, format!("[{alpha},{zulu}]"));
    }

    #[tokio::test]
    async fn movie_list_reports_download_state() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_movies(&fx);
        let alpha = r#"{"tmdb_id":12,"title":"Alpha Movie","year":2098,"poster_url":null,"released":false,"in_library":false,"download":null,"watched":false}"#;
        let search = |outcome, import_error: Option<&str>| LastSearch {
            at: 7,
            outcome,
            import_error: import_error.map(str::to_owned),
        };
        let tmdb = |n| TmdbId::new(n).expect("id");
        let stale = (tmdb(12), search(SearchOutcome::Failed, None));
        let cases = [
            (
                SearchOutcome::NotFound,
                None,
                r#"{"state":"not_found","searched_at":7}"#,
            ),
            (
                SearchOutcome::Failed,
                None,
                r#"{"state":"failed","searched_at":7}"#,
            ),
            (
                SearchOutcome::Sent(info_hash(1)),
                None,
                r#"{"state":"downloading","progress":42}"#,
            ),
            (
                SearchOutcome::Sent(info_hash(1)),
                Some("disk full"),
                r#"{"state":"import_failed","error":"disk full"}"#,
            ),
        ];
        for (outcome, error, state) in cases {
            *fx.movies.searches.lock().expect("lock") =
                vec![stale.clone(), (tmdb(11), search(outcome, error))];
            let r = send(&fx.app, "GET", "/api/movie-subscriptions", &headers, "").await;
            let zulu = ZULU_MOVIE.replace(
                '}',
                &format!(
                    r#","released":true,"in_library":false,"download":{state},"watched":false}}"#
                ),
            );
            assert_eq!(r.body, format!("[{alpha},{zulu}]"));
        }
    }

    async fn movie_write(fx: &Fixture, method: &str, headers: &[(&str, &str)], id: &str) -> Reply {
        let path = format!("/api/movie-subscriptions/{id}/watched");
        send(&fx.app, method, &path, headers, "").await
    }

    /// `"<tmdb_id>:<watched>"` of each row of the Movie list, in list order.
    async fn movie_marks_of(fx: &Fixture, headers: &[(&str, &str)]) -> Vec<String> {
        let r = send(&fx.app, "GET", "/api/movie-subscriptions", headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        r.body
            .split(r#""tmdb_id":"#)
            .skip(1)
            .map(|row| {
                let (id, rest) = row.split_once(',').expect("id");
                let (_, rest) = rest.split_once(r#""watched":"#).expect("watched");
                let (watched, _) = rest.split_once('}').expect("end");
                format!("{id}:{watched}")
            })
            .collect()
    }

    #[tokio::test]
    async fn a_user_marks_and_undoes_a_movie_for_themselves_only() {
        let fx = fixture().await;
        let admin = sign_in(&fx).await;
        let admin = json_headers(&admin);
        let body = r#"{"username":"bob","password":"bob pw"}"#;
        let r = send(&fx.app, "POST", "/api/users", &admin, body).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let alice = sign_in_with(&fx, ALICE).await;
        let alice = json_headers(&alice);
        let bob = sign_in_with(&fx, body).await;
        let bob = json_headers(&bob);
        seed_movies(&fx);
        let r = movie_write(&fx, "PUT", &alice, "11").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        assert_eq!(movie_marks_of(&fx, &alice).await, ["12:false", "11:true"]);
        assert_eq!(movie_marks_of(&fx, &bob).await, ["12:false", "11:false"]);
        assert_eq!(movie_marks_of(&fx, &admin).await, ["12:false", "11:false"]);
        for _ in 0..2 {
            let r = movie_write(&fx, "DELETE", &alice, "11").await;
            assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        }
        assert_eq!(movie_marks_of(&fx, &alice).await, ["12:false", "11:false"]);
        let r = movie_write(&fx, "PUT", &bob, "11").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        assert_eq!(movie_marks_of(&fx, &alice).await, ["12:false", "11:false"]);
        assert_eq!(movie_marks_of(&fx, &bob).await, ["12:false", "11:true"]);
    }

    #[tokio::test]
    async fn movie_watched_writes_map_errors_to_statuses() {
        use StatusCode as S;
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        seed_movies(&fx);
        let no_movie = r#"{"error":"unknown Movie"}"#;
        for (method, id, status, body) in [
            (
                "PUT",
                "12",
                S::CONFLICT,
                Some(r#"{"error":"cannot be marked as Watched"}"#),
            ),
            ("PUT", "99", S::NOT_FOUND, Some(no_movie)),
            ("DELETE", "99", S::NOT_FOUND, Some(no_movie)),
            ("PUT", "0", S::NOT_FOUND, Some(no_movie)),
            ("DELETE", "0", S::NOT_FOUND, Some(no_movie)),
            ("PUT", "x", S::BAD_REQUEST, None),
            ("DELETE", "12", S::NO_CONTENT, Some("")),
        ] {
            let r = movie_write(&fx, method, &headers, id).await;
            assert_eq!(r.status, status, "{method} {id}");
            if let Some(body) = body {
                assert_eq!(r.body, body, "{method} {id}");
            }
        }
    }

    #[tokio::test]
    async fn the_admin_cannot_write_movie_marks_and_writes_need_json() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let admin = sign_in(&fx).await;
        let admin = json_headers(&admin);
        seed_movies(&fx);
        for method in ["PUT", "DELETE"] {
            let r = movie_write(&fx, method, &admin, "11").await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "admin {method}");
            assert_eq!(
                r.body, r#"{"error":"only a User has Watched marks"}"#,
                "admin {method}"
            );
            let plain = [("cookie", cookie.as_str())];
            let r = movie_write(&fx, method, &plain, "11").await;
            assert_eq!(r.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{method}");
        }
        assert_eq!(
            movie_marks_of(&fx, &headers).await,
            ["12:false", "11:false"]
        );
    }

    #[tokio::test]
    async fn movie_metadata_failure_is_502() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        fx.metadata_down.store(true, Ordering::Relaxed);
        let down = r#"{"error":"metadata source failed"}"#;
        let r = send(&fx.app, "GET", "/api/movies?query=movie", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::BAD_GATEWAY, down));
        let r = subscribe_to_movie_id(&fx, &headers, 11).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::BAD_GATEWAY, down));
    }

    async fn subscribe_to_person_id(fx: &Fixture, headers: &[(&str, &str)], id: u32) -> Reply {
        let body = format!(r#"{{"tmdb_id":{id}}}"#);
        send(&fx.app, "POST", "/api/person-subscriptions", headers, &body).await
    }

    #[tokio::test]
    async fn people_search_lists_name_known_for_and_profile() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = send(
            &fx.app,
            "GET",
            "/api/people?query=%20person%20",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        let zed = r#"{"tmdb_id":22,"name":"Zed Actor","known_for":[],"profile_url":null}"#;
        let stub = r#"{"tmdb_id":21,"name":"Stub Director","known_for":["Zulu Movie","Alpha Movie"],"profile_url":"https://img/p.jpg"}"#;
        assert_eq!(r.body, format!("[{zed},{stub}]"));
        let r = send(&fx.app, "GET", "/api/people?query=nothing", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "[]"));
    }

    #[tokio::test]
    async fn blank_people_search_is_400() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let r = send(
            &fx.app,
            "GET",
            "/api/people?query=%20%20",
            &json_headers(&cookie),
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(r.body, r#"{"error":"search must not be empty"}"#);
    }

    #[tokio::test]
    async fn subscribing_to_a_person_twice_is_201_then_200_and_lists_their_movies_once() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = subscribe_to_person_id(&fx, &headers, 21).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = subscribe_to_person_id(&fx, &headers, 21).await;
        assert_eq!(r.status, StatusCode::OK);
        let r = send(&fx.app, "GET", "/api/movie-subscriptions", &headers, "").await;
        for (id, count) in [(11, 1), (12, 1), (13, 0)] {
            let found = r.body.matches(&format!("\"tmdb_id\":{id},")).count();
            assert_eq!(found, count, "{id} in {}", r.body);
        }
        settle().await;
        assert_eq!(fx.movie_searches.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_person_covering_a_subscribed_movie_lists_it_once() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = subscribe_to_movie_id(&fx, &headers, 11).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = subscribe_to_person_id(&fx, &headers, 22).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = send(&fx.app, "GET", "/api/movie-subscriptions", &headers, "").await;
        assert_eq!(r.body.matches("\"tmdb_id\":11,").count(), 1, "{}", r.body);
    }

    #[tokio::test]
    async fn subscribing_directly_to_a_movie_a_person_covers_is_201_then_200() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = subscribe_to_person_id(&fx, &headers, 22).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = subscribe_to_movie_id(&fx, &headers, 11).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = subscribe_to_movie_id(&fx, &headers, 11).await;
        assert_eq!(r.status, StatusCode::OK);
        let r = send(&fx.app, "GET", "/api/movie-subscriptions", &headers, "").await;
        assert_eq!(r.body.matches("\"tmdb_id\":11,").count(), 1, "{}", r.body);
    }

    #[tokio::test]
    async fn subscribing_to_an_unknown_person_is_404() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        for id in [99, 0] {
            let r = subscribe_to_person_id(&fx, &headers, id).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}");
            assert_eq!(r.body, r#"{"error":"unknown Person"}"#, "{id}");
        }
    }

    #[tokio::test]
    async fn person_subscriptions_are_listed_with_their_names() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = send(&fx.app, "GET", "/api/person-subscriptions", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "[]"));
        for id in [22, 21] {
            assert_eq!(
                subscribe_to_person_id(&fx, &headers, id).await.status,
                StatusCode::CREATED
            );
        }
        let r = send(&fx.app, "GET", "/api/person-subscriptions", &headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.body,
            r#"[{"tmdb_id":21,"name":"Stub Director"},{"tmdb_id":22,"name":"Zed Actor"}]"#
        );
    }

    #[tokio::test]
    async fn removing_a_person_subscription_is_204_then_unknown() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        for id in [21, 22] {
            subscribe_to_person_id(&fx, &headers, id).await;
        }
        let r = send(
            &fx.app,
            "DELETE",
            "/api/person-subscriptions/21",
            &headers,
            "",
        )
        .await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::NO_CONTENT, ""));
        let r = send(&fx.app, "GET", "/api/person-subscriptions", &headers, "").await;
        assert_eq!(r.body, r#"[{"tmdb_id":22,"name":"Zed Actor"}]"#);
        let unknown = r#"{"error":"unknown Person"}"#;
        for id in [21, 0] {
            let path = format!("/api/person-subscriptions/{id}");
            let r = send(&fx.app, "DELETE", &path, &headers, "").await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(r.body, unknown, "{path}");
        }
        let shows = send(&fx.app, "DELETE", "/api/subscriptions/abc", &headers, "").await;
        let r = send(
            &fx.app,
            "DELETE",
            "/api/person-subscriptions/abc",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, shows.status);
    }

    #[tokio::test]
    async fn person_metadata_failure_is_502() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        fx.metadata_down.store(true, Ordering::Relaxed);
        let down = r#"{"error":"metadata source failed"}"#;
        let r = send(&fx.app, "GET", "/api/people?query=person", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::BAD_GATEWAY, down));
        let r = subscribe_to_person_id(&fx, &headers, 21).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::BAD_GATEWAY, down));
    }

    #[tokio::test]
    async fn admin_may_search_people_and_subscribe_to_one() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        let r = send(&fx.app, "GET", "/api/people?query=person", &headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        let r = subscribe_to_person_id(&fx, &headers, 21).await;
        assert_eq!(r.status, StatusCode::CREATED);
    }

    async fn subscribe_to_artist_id(fx: &Fixture, headers: &[(&str, &str)], mbid: &str) -> Reply {
        let body = format!(r#"{{"mbid":"{mbid}"}}"#);
        send(&fx.app, "POST", "/api/artist-subscriptions", headers, &body).await
    }

    #[tokio::test]
    async fn artist_search_lists_name_kind_country_and_disambiguation() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = send(
            &fx.app,
            "GET",
            "/api/artists?query=%20artist%20",
            &headers,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        let zulu = r#"{"mbid":"00000000-0000-4000-8000-000000000032","name":"Zulu Band","kind":"Group","country":"gb","disambiguation":"UK rock band"}"#;
        let alpha = r#"{"mbid":"00000000-0000-4000-8000-000000000031","name":"Alpha Solo","kind":null,"country":null,"disambiguation":null}"#;
        assert_eq!(r.body, format!("[{zulu},{alpha}]"));
        let r = send(&fx.app, "GET", "/api/artists?query=nothing", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "[]"));
    }

    #[tokio::test]
    async fn blank_artist_search_is_400() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let r = send(
            &fx.app,
            "GET",
            "/api/artists?query=%20%20",
            &json_headers(&cookie),
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(r.body, r#"{"error":"search must not be empty"}"#);
    }

    #[tokio::test]
    async fn subscribing_to_an_artist_twice_is_201_then_200_with_its_stored_id() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let stored = r#"{"mbid":"00000000-0000-4000-8000-000000000031"}"#;
        let r = subscribe_to_artist_id(&fx, &headers, mbid(31).as_str()).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::CREATED, stored));
        let r = subscribe_to_artist_id(&fx, &headers, mbid(31).as_str()).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, stored));
        let r = subscribe_to_artist_id(&fx, &headers, mbid(30).as_str()).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, stored));
    }

    #[tokio::test]
    async fn subscribing_to_an_unknown_artist_is_404() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        for id in [mbid(99).as_str(), "not-a-uuid", ""] {
            let r = subscribe_to_artist_id(&fx, &headers, id).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}");
            assert_eq!(r.body, r#"{"error":"unknown Artist"}"#, "{id}");
        }
    }

    #[tokio::test]
    async fn subscribed_artists_are_listed_in_the_store_order() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = send(&fx.app, "GET", "/api/artist-subscriptions", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "[]"));
        subscribe_to_artist_id(&fx, &headers, mbid(32).as_str()).await;
        subscribe_to_artist_id(&fx, &headers, mbid(31).as_str()).await;
        let r = send(&fx.app, "GET", "/api/artist-subscriptions", &headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        let zulu = r#"{"mbid":"00000000-0000-4000-8000-000000000032","name":"Zulu Band","kind":"Group","country":"gb","disambiguation":"UK rock band"}"#;
        let alpha = r#"{"mbid":"00000000-0000-4000-8000-000000000031","name":"Alpha Solo","kind":null,"country":null,"disambiguation":null}"#;
        assert_eq!(r.body, format!("[{zulu},{alpha}]"));
    }

    #[tokio::test]
    async fn artist_albums_carry_their_library_state_needs_check_and_import_error() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        subscribe_to_artist_id(&fx, &headers, mbid(31).as_str()).await;
        let uri = "/api/artist-subscriptions/00000000-0000-4000-8000-000000000031/albums";
        let r = send(&fx.app, "GET", uri, &headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        let zeta = r#"{"mbid":"00000000-0000-4000-8000-000000000042","title":"Zeta Album","year":null,"in_library":true,"needs_check":true,"import_error":null}"#;
        let first = r#"{"mbid":"00000000-0000-4000-8000-000000000041","title":"First Album","year":2001,"in_library":false,"needs_check":false,"import_error":"disk full"}"#;
        let third = r#"{"mbid":"00000000-0000-4000-8000-000000000043","title":"Third Album","year":2003,"in_library":true,"needs_check":false,"import_error":null}"#;
        let fourth = r#"{"mbid":"00000000-0000-4000-8000-000000000044","title":"Fourth Album","year":2004,"in_library":false,"needs_check":false,"import_error":null}"#;
        assert_eq!(r.body, format!("[{zeta},{first},{third},{fourth}]"));
    }

    #[tokio::test]
    async fn albums_of_an_unsubscribed_artist_are_404() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        subscribe_to_artist_id(&fx, &headers, mbid(31).as_str()).await;
        for id in [mbid(32).as_str(), mbid(99).as_str(), "not-a-uuid"] {
            let uri = format!("/api/artist-subscriptions/{id}/albums");
            let r = send(&fx.app, "GET", &uri, &headers, "").await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}");
            assert_eq!(r.body, r#"{"error":"unknown Artist"}"#, "{id}");
        }
    }

    #[tokio::test]
    async fn artist_metadata_failure_is_502() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        fx.metadata_down.store(true, Ordering::Relaxed);
        let down = r#"{"error":"metadata source failed"}"#;
        let r = send(&fx.app, "GET", "/api/artists?query=artist", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::BAD_GATEWAY, down));
        let r = subscribe_to_artist_id(&fx, &headers, mbid(31).as_str()).await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::BAD_GATEWAY, down));
    }

    async fn create_token(fx: &Fixture, headers: &[(&str, &str)], name: &str) -> Reply {
        let body = format!(r#"{{"name":"{name}"}}"#);
        send(&fx.app, "POST", "/api/access-tokens", headers, &body).await
    }

    fn secret_of(r: &Reply) -> String {
        let (_, rest) = r.body.split_once(r#""token":""#).expect("token field");
        rest.split('"').next().expect("token").to_owned()
    }

    #[tokio::test]
    async fn user_creates_lists_and_revokes_access_tokens() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        let r = create_token(&fx, &headers, "assistant").await;
        assert_eq!(r.status, StatusCode::CREATED);
        let secret = secret_of(&r);
        assert!(
            secret.len() == 64 && secret.bytes().all(|b| b.is_ascii_hexdigit()),
            "{secret}"
        );
        let listed = send(&fx.app, "GET", "/api/access-tokens", &headers, "").await;
        assert_eq!(listed.status, StatusCode::OK);
        assert_eq!(
            listed.body,
            r#"[{"id":1,"name":"assistant","created_at":1000000}]"#
        );
        assert!(!listed.body.contains(&secret));
        let r = send(&fx.app, "DELETE", "/api/access-tokens/1", &headers, "").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let listed = send(&fx.app, "GET", "/api/access-tokens", &headers, "").await;
        assert_eq!(listed.body, "[]");
        let r = send(&fx.app, "DELETE", "/api/access-tokens/1", &headers, "").await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn user_cannot_revoke_another_users_token() {
        let fx = fixture().await;
        let admin = sign_in(&fx).await;
        let body = r#"{"username":"bob","password":"bob pw"}"#;
        let r = send(&fx.app, "POST", "/api/users", &json_headers(&admin), body).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let alice = sign_in_with(&fx, ALICE).await;
        let alice = json_headers(&alice);
        let bob = sign_in_with(&fx, body).await;
        let bob = json_headers(&bob);
        let r = create_token(&fx, &alice, "assistant").await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = send(&fx.app, "DELETE", "/api/access-tokens/1", &bob, "").await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        let listed = send(&fx.app, "GET", "/api/access-tokens", &alice, "").await;
        assert!(
            listed.body.contains(r#""name":"assistant""#),
            "{}",
            listed.body
        );
    }

    #[tokio::test]
    async fn admin_has_no_access_tokens() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        let denied = r#"{"error":"only a User has access tokens"}"#;
        let r = send(&fx.app, "GET", "/api/access-tokens", &headers, "").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::FORBIDDEN, denied));
        let r = create_token(&fx, &headers, "assistant").await;
        assert_eq!((r.status, r.body.as_str()), (StatusCode::FORBIDDEN, denied));
    }

    #[tokio::test]
    async fn token_name_must_be_1_to_100_chars() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        for name in [" ".to_owned(), "a".repeat(101)] {
            let r = create_token(&fx, &headers, &name).await;
            assert_eq!(r.status, StatusCode::BAD_REQUEST, "{} chars", name.len());
        }
        let r = create_token(&fx, &headers, &"a".repeat(100)).await;
        assert_eq!(r.status, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn access_token_does_not_sign_in_to_api_or_pages() {
        let fx = fixture().await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let r = create_token(&fx, &json_headers(&cookie), "assistant").await;
        assert_eq!(r.status, StatusCode::CREATED);
        let secret = secret_of(&r);
        let bearer = format!("Bearer {secret}");
        let bearer = [("authorization", bearer.as_str())];
        for path in ["/api/me", "/api/access-tokens"] {
            let r = send(&fx.app, "GET", path, &bearer, "").await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
        }
        let r = send(&fx.app, "GET", "/", &bearer, "").await;
        assert_eq!(r.status, StatusCode::SEE_OTHER);
        assert_eq!(r.headers[LOCATION], "/sign-in");
        let forged = format!("entertainarr_session={secret}");
        let r = send(&fx.app, "GET", "/api/me", &[("cookie", &forged)], "").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }

    const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

    async fn assistant_token(fx: &Fixture, login: &str) -> String {
        let cookie = sign_in_with(fx, login).await;
        secret_of(&create_token(fx, &json_headers(&cookie), "assistant").await)
    }

    fn bearer(secret: &str) -> String {
        format!("Bearer {secret}")
    }

    async fn rpc(fx: &Fixture, method: &str, headers: &[(&str, &str)], body: &str) -> Reply {
        send(&fx.app, method, "/mcp", headers, body).await
    }

    fn as_json(body: &str) -> serde_json::Value {
        serde_json::from_str(body).expect("json body")
    }

    #[tokio::test]
    async fn assistant_endpoint_refuses_every_request_without_a_valid_token() {
        let fx = fixture().await;
        let secret = assistant_token(&fx, ALICE).await;
        let good = bearer(&secret);
        let r = rpc(&fx, "POST", &[("authorization", &good)], PING).await;
        assert_eq!(r.status, StatusCode::OK);
        let cookie = sign_in_with(&fx, ALICE).await;
        let r = send(
            &fx.app,
            "DELETE",
            "/api/access-tokens/1",
            &json_headers(&cookie),
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let wrong = bearer(&"0".repeat(64));
        let basic = format!("Basic {secret}");
        let credentials: [Vec<(&str, &str)>; 6] = [
            vec![],
            vec![("authorization", &wrong)],
            vec![("authorization", &basic)],
            vec![("authorization", &good)],
            vec![("cookie", &cookie)],
            vec![("origin", "https://evil.example")],
        ];
        let oversized = "x".repeat(3 * 1024 * 1024);
        let mut first: Option<HeaderMap> = None;
        for headers in &credentials {
            for method in ["POST", "GET", "DELETE"] {
                for body in ["{not json", PING, oversized.as_str()] {
                    let r = rpc(&fx, method, headers, body).await;
                    let what = format!("{method} {headers:?} {} bytes", body.len());
                    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{what}");
                    assert_eq!(r.body, r#"{"error":"invalid access token"}"#, "{what}");
                    assert_eq!(r.headers["www-authenticate"], "Bearer", "{what}");
                    assert_eq!(r.headers, *first.get_or_insert(r.headers.clone()), "{what}");
                }
            }
        }
    }

    #[tokio::test]
    async fn assistant_endpoint_refuses_any_origin() {
        let fx = fixture().await;
        let auth = bearer(&assistant_token(&fx, ALICE).await);
        let origin = [
            ("authorization", auth.as_str()),
            ("origin", "https://evil.example"),
        ];
        let r = rpc(&fx, "POST", &origin, PING).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(r.body, r#"{"error":"origin not allowed"}"#);
        let r = rpc(&fx, "POST", &origin[..1], PING).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            as_json(&r.body),
            serde_json::json!({"jsonrpc":"2.0","id":1,"result":{}})
        );
    }

    #[tokio::test]
    async fn assistant_endpoint_rejects_an_unsupported_protocol_version() {
        let fx = fixture().await;
        let auth = bearer(&assistant_token(&fx, ALICE).await);
        let a = auth.as_str();
        let r = rpc(
            &fx,
            "POST",
            &[("authorization", a), ("mcp-protocol-version", "1999-01-01")],
            PING,
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert_eq!(r.body, r#"{"error":"unsupported protocol version"}"#);
        for version in ["2025-06-18", "2025-03-26"] {
            let r = rpc(
                &fx,
                "POST",
                &[("authorization", a), ("mcp-protocol-version", version)],
                PING,
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{version}");
        }
        let r = rpc(&fx, "POST", &[("authorization", &auth)], PING).await;
        assert_eq!(r.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn assistant_endpoint_allows_only_post() {
        let fx = fixture().await;
        let auth = bearer(&assistant_token(&fx, ALICE).await);
        for method in ["GET", "DELETE"] {
            let r = rpc(&fx, method, &[("authorization", &auth)], "").await;
            assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
            assert_eq!(r.headers["allow"], "POST", "{method}");
        }
    }

    #[tokio::test]
    async fn assistant_endpoint_validates_json_rpc_messages() {
        let fx = fixture().await;
        let auth = bearer(&assistant_token(&fx, ALICE).await);
        let envelope = |code: i64, message: &str| serde_json::json!({"jsonrpc":"2.0","id":null,"error":{"code":code,"message":message}});
        let invalid = envelope(-32600, "invalid request");
        let ok = |id: serde_json::Value| serde_json::json!({"jsonrpc":"2.0","id":id,"result":{}});
        let table = [
            ("{not json", 400, Some(envelope(-32700, "parse error"))),
            ("[]", 400, Some(invalid.clone())),
            ("{}", 400, Some(invalid.clone())),
            (
                r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#,
                400,
                Some(invalid.clone()),
            ),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":7}"#,
                400,
                Some(invalid.clone()),
            ),
            (
                r#"{"jsonrpc":"2.0","id":true,"method":"ping"}"#,
                400,
                Some(invalid.clone()),
            ),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":3}"#,
                400,
                Some(invalid.clone()),
            ),
            (
                r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
                400,
                Some(invalid),
            ),
            (
                r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
                200,
                Some(ok(serde_json::json!(null))),
            ),
            (
                r#"{"jsonrpc":"2.0","id":"a","method":"ping"}"#,
                200,
                Some(ok(serde_json::json!("a"))),
            ),
            (
                r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#,
                200,
                Some(ok(serde_json::json!(7))),
            ),
            (
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                202,
                None,
            ),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"resources/list"}"#,
                200,
                Some(
                    serde_json::json!({"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"method not found"}}),
                ),
            ),
        ];
        for (body, status, expected) in table {
            let r = rpc(&fx, "POST", &[("authorization", &auth)], body).await;
            assert_eq!(r.status.as_u16(), status, "{body}");
            match expected {
                Some(value) => assert_eq!(as_json(&r.body), value, "{body}"),
                None => assert_eq!(r.body, "", "{body}"),
            }
        }
    }

    #[tokio::test]
    async fn assistant_endpoint_refuses_an_oversized_body_after_auth() {
        let fx = fixture().await;
        let auth = bearer(&assistant_token(&fx, ALICE).await);
        let body = "x".repeat(64 * 1024 + 1);
        let r = rpc(&fx, "POST", &[("authorization", &auth)], &body).await;
        assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(r.body, r#"{"error":"request too large"}"#);
    }

    async fn rpc_call(
        fx: &Fixture,
        secret: &str,
        method: &str,
        params: serde_json::Value,
    ) -> serde_json::Value {
        let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let auth = bearer(secret);
        let r = rpc(fx, "POST", &[("authorization", &auth)], &body.to_string()).await;
        assert_eq!(r.status, StatusCode::OK);
        as_json(&r.body)
    }

    fn rpc_error_of(reply: &serde_json::Value) -> (i64, &str) {
        let error = &reply["error"];
        (
            error["code"].as_i64().expect("code"),
            error["message"].as_str().expect("message"),
        )
    }

    async fn call_tool(
        fx: &Fixture,
        secret: &str,
        name: &str,
        cursor: Option<&str>,
    ) -> serde_json::Value {
        let arguments = cursor.map_or_else(
            || serde_json::json!({}),
            |c| serde_json::json!({"cursor": c}),
        );
        let reply = rpc_call(
            fx,
            secret,
            "tools/call",
            serde_json::json!({"name": name, "arguments": arguments}),
        )
        .await;
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        assert_eq!(
            reply["result"],
            serde_json::json!({"content":[{"type":"text","text":text}],"isError":false})
        );
        as_json(text)
    }

    #[tokio::test]
    async fn assistant_initializes_with_a_valid_token() {
        let fx = fixture().await;
        let secret = assistant_token(&fx, ALICE).await;
        for (asked, answered) in [("2025-03-26", "2025-03-26"), ("1999-01-01", "2025-06-18")] {
            let reply = rpc_call(
                &fx,
                &secret,
                "initialize",
                serde_json::json!({"protocolVersion":asked,"capabilities":{},"clientInfo":{"name":"t","version":"1"}}),
            )
            .await;
            assert_eq!(
                reply,
                serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":answered,"capabilities":{"tools":{}},"serverInfo":{"name":"entertainarr","version":env!("CARGO_PKG_VERSION")}}}),
                "{asked}"
            );
        }
    }

    #[tokio::test]
    async fn assistant_lists_only_read_only_tools() {
        let fx = fixture().await;
        let secret = assistant_token(&fx, ALICE).await;
        let reply = rpc_call(&fx, &secret, "tools/list", serde_json::json!({})).await;
        let tools = reply["result"]["tools"].as_array().expect("tools");
        let names: Vec<_> = tools.iter().map(|t| t["name"].as_str()).collect();
        assert_eq!(
            names,
            [Some("subscriptions"), Some("watched"), Some("library")]
        );
        for tool in tools {
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
        }
        let reply = rpc_call(
            &fx,
            &secret,
            "tools/call",
            serde_json::json!({"name":"subscribe","arguments":{"tmdb_id":1}}),
        )
        .await;
        assert_eq!(rpc_error_of(&reply).0, -32602);
        let cookie = sign_in_with(&fx, ALICE).await;
        let r = send(
            &fx.app,
            "GET",
            "/api/subscriptions",
            &json_headers(&cookie),
            "",
        )
        .await;
        assert_eq!(r.body, "[]");
    }

    #[tokio::test]
    async fn assistant_sees_only_its_users_watched_marks() {
        let fx = fixture().await;
        let admin = sign_in(&fx).await;
        let bob_login = r#"{"username":"bob","password":"bob pw"}"#;
        let r = send(
            &fx.app,
            "POST",
            "/api/users",
            &json_headers(&admin),
            bob_login,
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED);
        let alice_secret = assistant_token(&fx, ALICE).await;
        let bob_secret = assistant_token(&fx, bob_login).await;
        let alice = sign_in_with(&fx, ALICE).await;
        let alice = json_headers(&alice);
        let bob = sign_in_with(&fx, bob_login).await;
        let bob = json_headers(&bob);
        assert_eq!(
            subscribe_to(&fx, &alice, 1).await.status,
            StatusCode::CREATED
        );
        let r = subscribe_to_movie_id(&fx, &alice, 11).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = put_or_delete(&fx, "PUT", &alice, "1/episodes/1/1/watched").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let r = send(
            &fx.app,
            "PUT",
            "/api/movie-subscriptions/11/watched",
            &alice,
            "",
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let r = put_or_delete(&fx, "PUT", &bob, "1/episodes/1/2/watched").await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let pilot = serde_json::json!({"kind":"episode","show_tmdb_id":1,"show":"The Office","season":1,"number":1,"title":"Pilot"});
        let diversity = serde_json::json!({"kind":"episode","show_tmdb_id":1,"show":"The Office","season":1,"number":2,"title":"Diversity Day"});
        let zulu =
            serde_json::json!({"kind":"movie","tmdb_id":11,"title":"Zulu Movie","year":2021});
        assert_eq!(
            call_tool(&fx, &alice_secret, "watched", None).await,
            serde_json::json!({"items":[pilot, zulu]})
        );
        assert_eq!(
            call_tool(&fx, &bob_secret, "watched", None).await,
            serde_json::json!({"items":[diversity]})
        );
        let reply = rpc_call(
            &fx,
            &alice_secret,
            "tools/call",
            serde_json::json!({"name":"watched","arguments":{"cursor":"x"}}),
        )
        .await;
        assert_eq!(rpc_error_of(&reply).0, -32602);
    }

    #[tokio::test]
    async fn assistant_lists_the_library_by_artist_show_and_movie() {
        let fx = fixture().await;
        let secret = assistant_token(&fx, ALICE).await;
        let cookie = sign_in_with(&fx, ALICE).await;
        let headers = json_headers(&cookie);
        assert_eq!(
            subscribe_to(&fx, &headers, 1).await.status,
            StatusCode::CREATED
        );
        for id in [11, 12] {
            let r = subscribe_to_movie_id(&fx, &headers, id).await;
            assert_eq!(r.status, StatusCode::CREATED);
        }
        let r = subscribe_to_artist_id(&fx, &headers, mbid(31).as_str()).await;
        assert_eq!(r.status, StatusCode::CREATED);
        fx.shows.mark_in_library(1, 1, 1);
        fx.movies
            .library
            .lock()
            .expect("lock")
            .push(TmdbId::new(11).expect("id"));
        let zeta = serde_json::json!({"kind":"album","artist":"Alpha Solo","mbid":"00000000-0000-4000-8000-000000000042","title":"Zeta Album","year":null});
        let third = serde_json::json!({"kind":"album","artist":"Alpha Solo","mbid":"00000000-0000-4000-8000-000000000043","title":"Third Album","year":2003});
        let pilot = serde_json::json!({"kind":"episode","show_tmdb_id":1,"show":"The Office","season":1,"number":1,"title":"Pilot"});
        let zulu =
            serde_json::json!({"kind":"movie","tmdb_id":11,"title":"Zulu Movie","year":2021});
        assert_eq!(
            call_tool(&fx, &secret, "library", None).await,
            serde_json::json!({"items":[zeta, third, pilot, zulu]})
        );
    }

    #[tokio::test]
    async fn assistant_lists_the_households_subscriptions_with_name_and_year() {
        let fx = fixture().await;
        let admin = sign_in(&fx).await;
        let bob_login = r#"{"username":"bob","password":"bob pw"}"#;
        let r = send(
            &fx.app,
            "POST",
            "/api/users",
            &json_headers(&admin),
            bob_login,
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED);
        let secret = assistant_token(&fx, ALICE).await;
        let alice = sign_in_with(&fx, ALICE).await;
        let alice = json_headers(&alice);
        let bob = sign_in_with(&fx, bob_login).await;
        let bob = json_headers(&bob);
        assert_eq!(
            subscribe_to(&fx, &alice, 1).await.status,
            StatusCode::CREATED
        );
        let r = subscribe_to_movie_id(&fx, &alice, 11).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = subscribe_to_person_id(&fx, &alice, 21).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let r = subscribe_to_artist_id(&fx, &bob, mbid(31).as_str()).await;
        assert_eq!(r.status, StatusCode::CREATED);
        let items = [
            serde_json::json!({"kind":"show","tmdb_id":1,"title":"The Office","year":2005}),
            serde_json::json!({"kind":"movie","tmdb_id":12,"title":"Alpha Movie","year":2098}),
            serde_json::json!({"kind":"movie","tmdb_id":11,"title":"Zulu Movie","year":2021}),
            serde_json::json!({"kind":"person","tmdb_id":21,"name":"Stub Director"}),
            serde_json::json!({"kind":"artist","mbid":"00000000-0000-4000-8000-000000000031","name":"Alpha Solo"}),
        ];
        assert_eq!(
            call_tool(&fx, &secret, "subscriptions", None).await,
            serde_json::json!({"items":items})
        );
    }

    #[tokio::test]
    async fn assistant_pages_a_large_library() {
        let fx = fixture().await;
        let secret = assistant_token(&fx, ALICE).await;
        let episodes = (1..=250)
            .map(|n| episode(1, n, "E", Some("1970-01-01")))
            .collect();
        assert!(
            fx.shows
                .insert_show(&show(9, "Long Show", None, episodes))
                .await
                .expect("seed Show")
        );
        for n in 1..=250 {
            fx.shows.mark_in_library(9, 1, n);
        }
        let numbers = |page: &serde_json::Value| -> Vec<u64> {
            page["items"]
                .as_array()
                .expect("items")
                .iter()
                .map(|i| i["number"].as_u64().expect("number"))
                .collect()
        };
        let first = call_tool(&fx, &secret, "library", None).await;
        assert_eq!(numbers(&first), (1..=200).collect::<Vec<_>>());
        assert_eq!(first["next_cursor"], "200");
        let second = call_tool(&fx, &secret, "library", Some("200")).await;
        assert_eq!(numbers(&second), (201..=250).collect::<Vec<_>>());
        assert!(second.get("next_cursor").is_none());
        let past = call_tool(&fx, &secret, "library", Some("1000")).await;
        assert_eq!(past, serde_json::json!({"items":[]}));
    }

    #[tokio::test]
    async fn assistant_validates_arguments_before_reading_and_hides_store_errors() {
        let fx = fixture().await;
        let secret = assistant_token(&fx, ALICE).await;
        fx.shows.down.store(true, Ordering::Relaxed);
        let call = |name: &str, arguments: serde_json::Value| {
            rpc_call(
                &fx,
                &secret,
                "tools/call",
                serde_json::json!({"name":name,"arguments":arguments}),
            )
        };
        for (arguments, message) in [
            (serde_json::json!({"cursor":"x"}), "invalid cursor"),
            (serde_json::json!({"cursor":7}), "invalid cursor"),
            (serde_json::json!([]), "invalid arguments"),
        ] {
            let reply = call("watched", arguments.clone()).await;
            assert_eq!(rpc_error_of(&reply), (-32602, message), "{arguments}");
        }
        for name in ["subscriptions", "watched", "library"] {
            let reply = call(name, serde_json::json!({})).await;
            assert_eq!(rpc_error_of(&reply), (-32603, "internal error"), "{name}");
            assert_eq!(
                reply,
                serde_json::json!({"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"internal error"}}),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn admin_may_search_artists_and_subscribe_to_one() {
        let fx = fixture().await;
        let cookie = sign_in(&fx).await;
        let headers = json_headers(&cookie);
        let r = send(&fx.app, "GET", "/api/artists?query=artist", &headers, "").await;
        assert_eq!(r.status, StatusCode::OK);
        let r = subscribe_to_artist_id(&fx, &headers, mbid(32).as_str()).await;
        assert_eq!(r.status, StatusCode::CREATED);
    }
}
