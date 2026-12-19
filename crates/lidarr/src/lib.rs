//! lidarr adapter for the core `LidarrSource` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::time::Duration;

use entertainarr_core::{
    Error as CoreError, LidarrAlbum, LidarrArtist, LidarrSource, MusicBrainzId,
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

/// Reads artists from the lidarr each call names; it keeps no key.
#[derive(Debug)]
pub struct Lidarr {
    client: reqwest::Client,
}

impl Lidarr {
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
            .map_err(|_| CoreError::Lidarr)?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(CoreError::LidarrRefused),
            status if !status.is_success() => Err(CoreError::Lidarr),
            _ => response.json().await.map_err(|_| CoreError::Lidarr),
        }
    }
}

impl LidarrSource for Lidarr {
    async fn artists(&self, url: &str, api_key: &str) -> Result<Vec<LidarrArtist>, CoreError> {
        let parsed = Url::parse(url).map_err(|_| CoreError::InvalidLidarr)?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(CoreError::InvalidLidarr);
        }
        let mut key = HeaderValue::from_str(api_key).map_err(|_| CoreError::InvalidLidarr)?;
        key.set_sensitive(true);
        let base = parsed.as_str().trim_end_matches('/');
        let artists: Vec<ArtistResource> = self.get(base, &key, "/api/v1/artist").await?;
        let albums: Vec<AlbumResource> = self.get(base, &key, "/api/v1/album").await?;
        let mut found = Vec::with_capacity(artists.len());
        for artist in artists {
            let path = format!("/api/v1/trackfile?artistId={}", artist.id);
            let files: Vec<TrackFileResource> = self.get(base, &key, &path).await?;
            let albums = albums
                .iter()
                .filter(|album| album.artist_id == artist.id)
                .filter_map(|album| {
                    let files: Vec<_> = files
                        .iter()
                        .filter(|file| file.album_id == album.id)
                        .map(|file| file.path.clone())
                        .collect();
                    (!files.is_empty()).then(|| LidarrAlbum {
                        title: album.title.clone().unwrap_or_default(),
                        id: album
                            .foreign_album_id
                            .as_deref()
                            .and_then(MusicBrainzId::parse),
                        files,
                    })
                })
                .collect();
            found.push(LidarrArtist {
                name: artist.artist_name.unwrap_or_default(),
                id: artist
                    .foreign_artist_id
                    .as_deref()
                    .and_then(MusicBrainzId::parse),
                albums,
            });
        }
        Ok(found)
    }
}

// lidarr omits null fields, so an absent field reads as None.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArtistResource {
    id: i64,
    artist_name: Option<String>,
    foreign_artist_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlbumResource {
    id: i64,
    artist_id: i64,
    title: Option<String>,
    foreign_album_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrackFileResource {
    album_id: i64,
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
    // Every artist's albums: 80 is Eight's, 71 has no file.
    const ALBUMS: &str = r#"[
        {"id":80,"artistId":8,"title":"One"},
        {"id":72,"artistId":7,"title":"Two"},
        {"id":70,"artistId":7,"title":"One","foreignAlbumId":"D74B1B7F-71A5-4011-9441-D0B5E4122711"},
        {"id":71,"artistId":7,"title":"Three"}
    ]"#;
    const SEVEN_FILES: &str = r#"[
        {"albumId":70,"path":"/music/Seven/One/CD2/01.flac"},
        {"albumId":72,"path":"/music/Seven/Two/01.flac"},
        {"albumId":80,"path":"/music/Seven/Gone/01.flac"},
        {"albumId":70,"path":"/music/Seven/One/CD1/01.flac"}
    ]"#;
    const ARTISTS: &str = r#"[
        {"id":1,"artistName":"Zulu","foreignArtistId":"a74b1b7f-71a5-4011-9441-d0b5e4122711"},
        {"id":2,"artistName":"Mike","foreignArtistId":"B74B1B7F-71A5-4011-9441-D0B5E4122711"},
        {"id":3,"artistName":"Kilo","foreignArtistId":"not-a-uuid"},
        {"id":4,"foreignArtistId":"c74b1b7f-71a5-4011-9441-d0b5e4122711"},
        {"id":5,"artistName":"Echo"}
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

    async fn artists(url: &str, key: &str) -> Result<Vec<LidarrArtist>, CoreError> {
        within(Lidarr::new().expect("client").artists(url, key)).await
    }

    fn artist(name: &str, id: Option<&str>) -> LidarrArtist {
        LidarrArtist {
            name: name.to_owned(),
            id: id.map(|id| MusicBrainzId::parse(id).expect("id")),
            albums: Vec::new(),
        }
    }

    fn album(title: &str, id: Option<&str>, files: &[Option<&str>]) -> LidarrAlbum {
        LidarrAlbum {
            title: title.to_owned(),
            id: id.map(|id| MusicBrainzId::parse(id).expect("id")),
            files: files.iter().map(|file| file.map(str::to_owned)).collect(),
        }
    }

    fn assert_clean(name: &str, result: &Result<Vec<LidarrArtist>, CoreError>, host_port: &str) {
        let error = result.as_ref().expect_err(name);
        let text = format!("{error} {error:?}");
        assert!(!text.contains(KEY), "{name}: {text}");
        assert!(!text.contains(host_port), "{name}: {text}");
    }

    #[tokio::test]
    async fn artists_carry_their_name_and_musicbrainz_id() {
        let mut replies = vec![reply(200, ARTISTS), reply(200, "[]")];
        replies.extend((0..5).map(|_| reply(200, "[]")));
        let stub = stub(replies).await;
        let found = artists(&stub.base_url, KEY).await.expect("artists");
        let expected = [
            artist("Zulu", Some("a74b1b7f-71a5-4011-9441-d0b5e4122711")),
            artist("Mike", Some("b74b1b7f-71a5-4011-9441-d0b5e4122711")),
            artist("Kilo", None),
            artist("", Some("c74b1b7f-71a5-4011-9441-d0b5e4122711")),
            artist("Echo", None),
        ];
        assert_eq!(found, expected);
        let heads = stub.finish().await;
        let targets: Vec<_> = heads.iter().map(|head| target(head)).collect();
        let files = (1..=5).map(|id| format!("/api/v1/trackfile?artistId={id}"));
        let expected: Vec<_> = ["/api/v1/artist", "/api/v1/album"]
            .map(str::to_owned)
            .into_iter()
            .chain(files)
            .collect();
        assert_eq!(targets, expected);
    }

    #[tokio::test]
    async fn artists_carry_their_albums_with_track_files() {
        let stub = stub(vec![
            reply(
                200,
                r#"[{"id":7,"artistName":"Seven"},{"id":8,"artistName":"Eight"}]"#,
            ),
            reply(200, ALBUMS),
            reply(200, SEVEN_FILES),
            reply(200, r#"[{"albumId":80,"path":"/music/Eight/One/01.flac"}]"#),
        ])
        .await;
        let found = artists(&stub.base_url, KEY).await.expect("artists");
        let expected = [
            LidarrArtist {
                albums: vec![
                    album("Two", None, &[Some("/music/Seven/Two/01.flac")]),
                    album(
                        "One",
                        Some("d74b1b7f-71a5-4011-9441-d0b5e4122711"),
                        &[
                            Some("/music/Seven/One/CD2/01.flac"),
                            Some("/music/Seven/One/CD1/01.flac"),
                        ],
                    ),
                ],
                ..artist("Seven", None)
            },
            LidarrArtist {
                albums: vec![album("One", None, &[Some("/music/Eight/One/01.flac")])],
                ..artist("Eight", None)
            },
        ];
        assert_eq!(found, expected);
        let heads = stub.finish().await;
        let targets: Vec<_> = heads.iter().map(|head| target(head)).collect();
        assert_eq!(
            targets,
            [
                "/api/v1/artist",
                "/api/v1/album",
                "/api/v1/trackfile?artistId=7",
                "/api/v1/trackfile?artistId=8",
            ]
        );
    }

    #[tokio::test]
    async fn absent_album_fields_read_as_empty() {
        let stub = stub(vec![
            reply(200, r#"[{"id":1}]"#),
            reply(
                200,
                r#"[{"id":10,"artistId":1},{"id":11,"artistId":1,"foreignAlbumId":"x"}]"#,
            ),
            reply(
                200,
                r#"[{"albumId":10},{"albumId":11,"path":"/music/a.flac"}]"#,
            ),
        ])
        .await;
        let found = artists(&stub.base_url, KEY).await.expect("artists");
        let expected = LidarrArtist {
            albums: vec![
                album("", None, &[None]),
                album("", None, &[Some("/music/a.flac")]),
            ],
            ..artist("", None)
        };
        assert_eq!(found, [expected]);
        stub.finish().await;
    }

    #[tokio::test]
    async fn api_key_goes_in_the_header_only() {
        let stub = stub(vec![
            reply(200, r#"[{"id":3}]"#),
            reply(200, "[]"),
            reply(200, "[]"),
        ])
        .await;
        let url = format!("{}/lidarr/", stub.base_url);
        artists(&url, KEY).await.expect("artists");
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
                "/lidarr/api/v1/artist",
                "/lidarr/api/v1/album",
                "/lidarr/api/v1/trackfile?artistId=3",
            ]
        );
    }

    #[tokio::test]
    async fn failures_name_no_secret() {
        let rows: [(&str, Vec<Reply>, bool); 10] = [
            ("401", vec![reply(401, "[]")], true),
            ("403", vec![reply(403, "[]")], true),
            ("500", vec![reply(500, "[]")], false),
            ("album 404", vec![reply(200, "[]"), reply(404, "[]")], false),
            ("not json", vec![reply(200, "not json")], false),
            (
                "object",
                vec![reply(200, r#"{"id":1,"artistName":"Zulu"}"#)],
                false,
            ),
            ("album 401", vec![reply(200, "[]"), reply(401, "[]")], true),
            (
                "album object",
                vec![reply(200, "[]"), reply(200, r#"{"id":1}"#)],
                false,
            ),
            (
                "files 401",
                vec![
                    reply(200, r#"[{"id":1}]"#),
                    reply(200, "[]"),
                    reply(401, "[]"),
                ],
                true,
            ),
            (
                "files object",
                vec![
                    reply(200, r#"[{"id":1}]"#),
                    reply(200, "[]"),
                    reply(200, "{}"),
                ],
                false,
            ),
        ];
        for (name, replies, refused) in rows {
            let stub = stub(replies).await;
            let result = artists(&stub.base_url, KEY).await;
            let host_port = host_port(&stub.base_url).to_owned();
            stub.abort();
            let as_expected = if refused {
                matches!(result, Err(CoreError::LidarrRefused))
            } else {
                matches!(result, Err(CoreError::Lidarr))
            };
            assert!(as_expected, "{name}: {result:?}");
            assert_clean(name, &result, &host_port);
        }

        // The first artist's files fail, so the second artist's are never asked for.
        let halted = stub(vec![
            reply(200, r#"[{"id":1},{"id":2}]"#),
            reply(200, "[]"),
            reply(200, "not json"),
            reply(200, "[]"),
        ])
        .await;
        let result = artists(&halted.base_url, KEY).await;
        assert!(matches!(result, Err(CoreError::Lidarr)), "stop");
        assert_eq!(halted.abort().len(), 3, "stop");

        let other = stub(vec![reply(200, "[]")]).await;
        let location = format!("{}/api/v1/artist", other.base_url);
        let stub = stub(vec![(302, location)]).await;
        let result = artists(&stub.base_url, KEY).await;
        assert!(matches!(result, Err(CoreError::Lidarr)), "redirect");
        assert_clean("redirect", &result, host_port(&stub.base_url));
        stub.abort();
        assert!(other.heads.lock().expect("lock").is_empty(), "redirect");
        other.abort();

        let closed = closed_url().await;
        let result = artists(&closed, KEY).await;
        assert!(matches!(result, Err(CoreError::Lidarr)), "closed");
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
            let result = artists(url, key).await;
            assert!(
                matches!(result, Err(CoreError::InvalidLidarr)),
                "{url} {key:?}"
            );
            let text = format!("{result:?}");
            assert!(!text.contains(KEY), "{text}");
        }
        let https = format!("https://{}", host_port(&closed));
        let result = artists(&https, KEY).await;
        assert!(matches!(result, Err(CoreError::Lidarr)), "https decoy");
    }

    #[tokio::test]
    async fn hung_lidarr_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let hold = tokio::spawn(async move {
            let _held = listener.accept().await;
            tokio::time::sleep(STEP * 2).await;
        });
        let lidarr = Lidarr::with_timeout(Duration::from_millis(200)).expect("client");
        let result = within(lidarr.artists(&base_url, KEY)).await;
        assert!(matches!(result, Err(CoreError::Lidarr)));
        hold.abort();
    }
}
