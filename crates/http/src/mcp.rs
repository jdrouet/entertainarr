//! Assistant endpoint: the bearer-guarded JSON-RPC subset of MCP described in ADR-0015.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::header::{ALLOW, AUTHORIZATION, ORIGIN, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use entertainarr_core::{
    AccessTokenStore, AccessTokens, AirDate, AlbumState, ArtistStore, Artists, EpisodeStatus,
    Error, Indexer, Metadata, MovieStatus, MovieStore, MovieWatching, Movies, MusicMetadata, Pause,
    PersonStore, Principal, ShowStore, Subscriptions, TorrentClient, WatchedStore, Watching,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::{SharedMovies, error, internal_error};

const BODY_LIMIT: usize = 64 * 1024;
const SUPPORTED_VERSIONS: [&str; 2] = ["2025-06-18", "2025-03-26"];
const PAGE_SIZE: usize = 200;

type RpcError = (i64, &'static str);

enum Message {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification,
}

/// Auth runs first, and the body is read last, so a refused caller learns nothing about the rest.
#[expect(
    clippy::too_many_arguments,
    reason = "one Arc per use case, as in the router"
)]
pub(crate) async fn mcp<
    S: AccessTokenStore,
    M: Metadata,
    T: ShowStore,
    V: MovieStore + PersonStore,
    W: WatchedStore,
    I: Indexer,
    C: TorrentClient,
    A: MusicMetadata,
    R: ArtistStore,
    P: Pause + Clone,
>(
    Extension(tokens): Extension<Arc<AccessTokens<S>>>,
    Extension(subscriptions): Extension<Arc<Subscriptions<M, T, I, C>>>,
    Extension(watching): Extension<Arc<Watching<T, W, I, C>>>,
    Extension(movie_watching): Extension<Arc<MovieWatching<V, W, I, C>>>,
    Extension(artists): Extension<Arc<Artists<A, R>>>,
    Extension(movies): Extension<SharedMovies<M, V, I, C, P>>,
    method: Method,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let Some(secret) = bearer(&headers) else {
        return refused();
    };
    let principal = match tokens.authenticate(secret).await {
        Ok(Some(principal)) => principal,
        Ok(None) => return refused(),
        Err(_) => return internal_error(),
    };
    if headers.contains_key(ORIGIN) {
        return error(StatusCode::FORBIDDEN, "origin not allowed");
    }
    let version_ok = headers
        .get("mcp-protocol-version")
        .is_none_or(|v| v.to_str().is_ok_and(|v| SUPPORTED_VERSIONS.contains(&v)));
    if !version_ok {
        return error(StatusCode::BAD_REQUEST, "unsupported protocol version");
    }
    if method != Method::POST {
        return (StatusCode::METHOD_NOT_ALLOWED, [(ALLOW, "POST")]).into_response();
    }
    let Ok(body) = to_bytes(body, BODY_LIMIT).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "request too large");
    };
    match parse(&body) {
        Err((code, message)) => rpc_error(StatusCode::BAD_REQUEST, &Value::Null, code, message),
        Ok(Message::Notification) => StatusCode::ACCEPTED.into_response(),
        Ok(Message::Request { id, method, params }) => {
            let result = match method.as_str() {
                "ping" => Ok(json!({})),
                "initialize" => Ok(initialize(&params)),
                "tools/list" => Ok(tools_list()),
                "tools/call" => {
                    call_tool(
                        &params,
                        &principal,
                        &subscriptions,
                        &watching,
                        &movie_watching,
                        &artists,
                        &movies,
                    )
                    .await
                }
                _ => Err((-32601, "method not found")),
            };
            match result {
                Ok(result) => reply(&id, &result),
                Err((code, message)) => rpc_error(StatusCode::OK, &id, code, message),
            }
        }
    }
}

fn initialize(params: &Value) -> Value {
    let version = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|v| SUPPORTED_VERSIONS.contains(v))
        .unwrap_or(SUPPORTED_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "entertainarr", "version": env!("CARGO_PKG_VERSION")},
    })
}

fn tools_list() -> Value {
    let tool = |name: &str, description: &str| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": {"cursor": {"type": "string"}},
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": true},
        })
    };
    json!({"tools": [
        tool("subscriptions", "The household's Subscriptions: Shows, Movies, People and Artists."),
        tool("watched", "The Episodes and Movies the signed-in User marked as Watched."),
        tool("library", "The Albums, Episodes and Movies in the Library."),
    ]})
}

async fn call_tool<
    M: Metadata,
    T: ShowStore,
    V: MovieStore + PersonStore,
    W: WatchedStore,
    I: Indexer,
    C: TorrentClient,
    A: MusicMetadata,
    R: ArtistStore,
    P: Pause + Clone,
>(
    params: &Value,
    principal: &Principal,
    subscriptions: &Subscriptions<M, T, I, C>,
    watching: &Watching<T, W, I, C>,
    movie_watching: &MovieWatching<V, W, I, C>,
    artists: &Artists<A, R>,
    movies: &Movies<M, V, I, C, P>,
) -> Result<Value, RpcError> {
    const INTERNAL: RpcError = (-32603, "internal error");
    let name = params.get("name").and_then(Value::as_str);
    if !matches!(name, Some("subscriptions" | "watched" | "library")) {
        return Err((-32602, "unknown tool"));
    }
    let arguments = match params.get("arguments") {
        None => None,
        Some(Value::Object(arguments)) => Some(arguments),
        Some(_) => return Err((-32602, "invalid arguments")),
    };
    let start = match arguments.and_then(|a| a.get("cursor")) {
        None => 0,
        Some(Value::String(c)) if c.bytes().all(|b| b.is_ascii_digit()) => {
            c.parse().map_err(|_| (-32602, "invalid cursor"))?
        }
        Some(_) => return Err((-32602, "invalid cursor")),
    };
    let items = match name {
        Some("subscriptions") => {
            household_subscriptions(principal, subscriptions, movie_watching, artists, movies).await
        }
        Some("library") => {
            library(principal, subscriptions, watching, movie_watching, artists).await
        }
        _ => watched(principal, subscriptions, watching, movie_watching).await,
    }
    .map_err(|_| INTERNAL)?;
    let page = page(items, start, PAGE_SIZE);
    let text = serde_json::to_string(&page).map_err(|_| INTERNAL)?;
    Ok(json!({"content": [{"type": "text", "text": text}], "isError": false}))
}

async fn household_subscriptions<
    M: Metadata,
    T: ShowStore,
    V: MovieStore + PersonStore,
    W: WatchedStore,
    I: Indexer,
    C: TorrentClient,
    A: MusicMetadata,
    R: ArtistStore,
    P: Pause + Clone,
>(
    principal: &Principal,
    subscriptions: &Subscriptions<M, T, I, C>,
    movie_watching: &MovieWatching<V, W, I, C>,
    artists: &Artists<A, R>,
    movies: &Movies<M, V, I, C, P>,
) -> Result<Vec<Item>, Error> {
    let mut items: Vec<Item> = subscriptions
        .list()
        .await?
        .into_iter()
        .map(|s| Item::Show {
            tmdb_id: s.id.get(),
            year: s.first_air_date.map(AirDate::year),
            title: s.title,
        })
        .collect();
    items.extend(
        movie_watching
            .movies(principal)
            .await?
            .into_iter()
            .map(|m| Item::Movie {
                tmdb_id: m.movie.summary.id.get(),
                year: m.movie.year(),
                title: m.movie.summary.title,
            }),
    );
    items.extend(
        movies
            .subscribed_people()
            .await?
            .into_iter()
            .map(|(id, name)| Item::Person {
                tmdb_id: id.get(),
                name,
            }),
    );
    items.extend(artists.list().await?.into_iter().map(|a| Item::Artist {
        mbid: a.id.as_str().to_owned(),
        name: a.name,
    }));
    Ok(items)
}

// ponytail: full read per page; push offsets into the stores if a large Library makes it slow.
async fn watched<
    M: Metadata,
    T: ShowStore,
    V: MovieStore,
    W: WatchedStore,
    I: Indexer,
    C: TorrentClient,
>(
    principal: &Principal,
    subscriptions: &Subscriptions<M, T, I, C>,
    watching: &Watching<T, W, I, C>,
    movie_watching: &MovieWatching<V, W, I, C>,
) -> Result<Vec<Item>, Error> {
    let mut items = Vec::new();
    for show in subscriptions.list().await? {
        match watching.episodes(principal, show.id).await {
            Ok(rows) => {
                items.extend(
                    rows.into_iter()
                        .filter(|r| r.watched)
                        .map(|r| Item::Episode {
                            show_tmdb_id: show.id.get(),
                            show: show.title.clone(),
                            season: r.episode.season.get(),
                            number: r.episode.number.get(),
                            title: r.episode.title,
                        }),
                );
            }
            Err(Error::UnknownShow) => {}
            Err(e) => return Err(e),
        }
    }
    items.extend(
        movie_watching
            .movies(principal)
            .await?
            .into_iter()
            .filter(|m| m.watched)
            .map(|m| Item::Movie {
                tmdb_id: m.movie.summary.id.get(),
                year: m.movie.year(),
                title: m.movie.summary.title,
            }),
    );
    Ok(items)
}

async fn library<
    M: Metadata,
    T: ShowStore,
    V: MovieStore,
    W: WatchedStore,
    I: Indexer,
    C: TorrentClient,
    A: MusicMetadata,
    R: ArtistStore,
>(
    principal: &Principal,
    subscriptions: &Subscriptions<M, T, I, C>,
    watching: &Watching<T, W, I, C>,
    movie_watching: &MovieWatching<V, W, I, C>,
    artists: &Artists<A, R>,
) -> Result<Vec<Item>, Error> {
    let mut items = Vec::new();
    for artist in artists.list().await? {
        match artists.albums(&artist.id).await {
            Ok(albums) => {
                items.extend(
                    albums
                        .into_iter()
                        .filter(|(_, state)| matches!(state, AlbumState::InLibrary { .. }))
                        .map(|(album, _)| Item::Album {
                            artist: artist.name.clone(),
                            mbid: album.id.as_str().to_owned(),
                            title: album.title,
                            year: album.year,
                        }),
                );
            }
            Err(Error::UnknownArtist) => {}
            Err(e) => return Err(e),
        }
    }
    for show in subscriptions.list().await? {
        match watching.episodes(principal, show.id).await {
            Ok(rows) => {
                items.extend(
                    rows.into_iter()
                        .filter(|r| r.status == EpisodeStatus::Library)
                        .map(|r| Item::Episode {
                            show_tmdb_id: show.id.get(),
                            show: show.title.clone(),
                            season: r.episode.season.get(),
                            number: r.episode.number.get(),
                            title: r.episode.title,
                        }),
                );
            }
            Err(Error::UnknownShow) => {}
            Err(e) => return Err(e),
        }
    }
    items.extend(
        movie_watching
            .movies(principal)
            .await?
            .into_iter()
            .filter(|m| m.status == MovieStatus::InLibrary)
            .map(|m| Item::Movie {
                tmdb_id: m.movie.summary.id.get(),
                year: m.movie.year(),
                title: m.movie.summary.title,
            }),
    );
    Ok(items)
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Item {
    Album {
        artist: String,
        mbid: String,
        title: String,
        year: Option<u16>,
    },
    Episode {
        show_tmdb_id: u32,
        show: String,
        season: u16,
        number: u16,
        title: String,
    },
    Movie {
        tmdb_id: u32,
        title: String,
        year: Option<u16>,
    },
    Show {
        tmdb_id: u32,
        title: String,
        year: Option<u16>,
    },
    Person {
        tmdb_id: u32,
        name: String,
    },
    Artist {
        mbid: String,
        name: String,
    },
}

#[derive(Serialize)]
struct Page<T> {
    items: Vec<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

fn page<T>(items: Vec<T>, start: usize, size: usize) -> Page<T> {
    let mut rest = items.into_iter().skip(start);
    let items: Vec<T> = rest.by_ref().take(size).collect();
    let next_cursor = rest.next().is_some().then(|| (start + size).to_string());
    Page { items, next_cursor }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers.get(AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("Bearer").then_some(token)
}

fn refused() -> Response {
    let mut res = error(StatusCode::UNAUTHORIZED, "invalid access token");
    res.headers_mut()
        .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    res
}

/// A missing `id` makes a notification; `"id":null` is still a request. The server sends no
/// requests, so a message without `method` (a client response) is invalid.
fn parse(body: &[u8]) -> Result<Message, RpcError> {
    const INVALID: RpcError = (-32600, "invalid request");
    let value: Value = serde_json::from_slice(body).map_err(|_| (-32700, "parse error"))?;
    let Value::Object(mut message) = value else {
        return Err(INVALID);
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(INVALID);
    }
    let id = message.remove("id");
    if id
        .as_ref()
        .is_some_and(|id| !matches!(id, Value::Null | Value::String(_) | Value::Number(_)))
    {
        return Err(INVALID);
    }
    let Some(Value::String(method)) = message.remove("method") else {
        return Err(INVALID);
    };
    let params = message.remove("params").unwrap_or(Value::Null);
    if !matches!(params, Value::Null | Value::Object(_) | Value::Array(_)) {
        return Err(INVALID);
    }
    Ok(id.map_or(Message::Notification, |id| Message::Request {
        id,
        method,
        params,
    }))
}

fn reply(id: &Value, result: &Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_error(status: StatusCode, id: &Value, code: i64, message: &str) -> Response {
    let body = json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}});
    (status, Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_splits_a_list() {
        let all = || (0..450).collect::<Vec<u32>>();
        let first = page(all(), 0, 200);
        assert_eq!(first.items, (0..200).collect::<Vec<_>>());
        assert_eq!(first.next_cursor.as_deref(), Some("200"));
        let last = page(all(), 400, 200);
        assert_eq!(last.items, (400..450).collect::<Vec<_>>());
        assert_eq!(last.next_cursor, None);
        let past = page(all(), 999, 200);
        assert_eq!(past.items, Vec::<u32>::new());
        assert_eq!(past.next_cursor, None);
    }
}
