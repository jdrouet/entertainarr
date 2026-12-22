//! qBittorrent adapter for the core `TorrentClient` port.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::fmt;
use std::path::{Component, PathBuf};
use std::time::Duration;

use entertainarr_core::{
    AddError, DownloadedFile, Error as CoreError, InfoHash, Torrent, TorrentClient, TorrentSource,
};
use reqwest::header::{COOKIE, HeaderValue, SET_COOKIE};
use reqwest::multipart::{Form, Part};
use reqwest::{RequestBuilder, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;

const TIMEOUT: Duration = Duration::from_secs(10);

/// The client could not be built. The text never carries the URL or the credentials.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("base URL is not valid")]
    InvalidUrl,
    #[error(transparent)]
    Client(#[from] reqwest::Error),
}

/// Adds and follows torrents through the qBittorrent Web API.
pub struct QBittorrent {
    client: reqwest::Client,
    base_url: String,
    credentials: Option<(String, String)>,
}

impl fmt::Debug for QBittorrent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QBittorrent")
            .field("has_credentials", &self.credentials.is_some())
            .finish_non_exhaustive()
    }
}

impl QBittorrent {
    /// # Errors
    /// Returns an error if the base URL is not valid or the HTTP client cannot be built.
    pub fn new(base_url: &str, credentials: Option<(&str, &str)>) -> Result<Self, Error> {
        Self::with_timeout(base_url, credentials, TIMEOUT)
    }

    fn with_timeout(
        base_url: &str,
        credentials: Option<(&str, &str)>,
        timeout: Duration,
    ) -> Result<Self, Error> {
        let url = Url::parse(base_url).map_err(|_| Error::InvalidUrl)?;
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            return Err(Error::InvalidUrl);
        }
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            credentials: credentials.map(|(user, pass)| (user.to_owned(), pass.to_owned())),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base_url)
    }

    /// The session cookie, or `None` when no credentials are set. Any failure leaves the request
    /// unsent. ponytail: cache the SID and re-login on 403 if the client complains.
    async fn login(&self) -> Result<Option<HeaderValue>, ()> {
        let Some((user, pass)) = &self.credentials else {
            return Ok(None);
        };
        let response = self
            .client
            .post(self.url("api/v2/auth/login"))
            .form(&[("username", user.as_str()), ("password", pass.as_str())])
            .send()
            .await
            .map_err(|_| ())?;
        if !response.status().is_success() {
            return Err(());
        }
        let mut cookie = response
            .headers()
            .get(SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim)
            .filter(|pair| {
                pair.split_once('=')
                    .is_some_and(|(name, _)| !name.is_empty())
            })
            .and_then(|pair| HeaderValue::from_str(pair).ok())
            .ok_or(())?;
        cookie.set_sensitive(true);
        match response.text().await {
            Ok(body) if body.trim() == "Ok." => Ok(Some(cookie)),
            _ => Err(()),
        }
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
        cookie: Option<HeaderValue>,
    ) -> Result<T, CoreError> {
        let request = self.client.get(self.url(path)).query(query);
        let response = with_cookie(request, cookie)
            .send()
            .await
            .map_err(|_| CoreError::TorrentClient)?;
        if !response.status().is_success() {
            return Err(CoreError::TorrentClient);
        }
        response.json().await.map_err(|_| CoreError::TorrentClient)
    }
}

fn with_cookie(request: RequestBuilder, cookie: Option<HeaderValue>) -> RequestBuilder {
    match cookie {
        Some(cookie) => request.header(COOKIE, cookie),
        None => request,
    }
}

/// Whether a listed torrent is the wanted one. A hybrid's torrent ID is not its v1 hash, and older
/// clients send no `infohash_v1`.
fn is_torrent(infohash_v1: &str, id: &str, wanted: &InfoHash) -> bool {
    [infohash_v1, id]
        .iter()
        .any(|hash| InfoHash::parse(hash).as_ref() == Some(wanted))
}

impl TorrentClient for QBittorrent {
    async fn add(&self, torrent: &Torrent) -> Result<(), AddError> {
        let cookie = self.login().await.map_err(|()| AddError::Rejected)?;
        let request = self.client.post(self.url("api/v2/torrents/add"));
        let request = match &torrent.source {
            TorrentSource::Magnet(link) => request.form(&[("urls", link.as_str())]),
            TorrentSource::File(bytes) => {
                let part = Part::bytes(bytes.clone())
                    .file_name("episode.torrent")
                    .mime_str("application/x-bittorrent")
                    .map_err(|_| AddError::Rejected)?;
                request.multipart(Form::new().part("torrents", part))
            }
        };
        let response = with_cookie(request, cookie).send().await.map_err(|error| {
            if error.is_connect() || error.is_builder() {
                AddError::Rejected
            } else {
                AddError::Unknown
            }
        })?;
        if !response.status().is_success() {
            return Err(AddError::Rejected);
        }
        match response.text().await {
            Ok(body) if body.trim() == "Fails." => Err(AddError::Rejected),
            Ok(_) => Ok(()),
            Err(_) => Err(AddError::Unknown),
        }
    }

    async fn progress(&self, hashes: &[InfoHash]) -> Result<Vec<(InfoHash, u8)>, CoreError> {
        if hashes.is_empty() {
            return Ok(Vec::new());
        }
        let cookie = self.login().await.map_err(|()| CoreError::TorrentClient)?;
        // The `hashes` filter only matches torrent IDs, so it would omit hybrids.
        // ponytail: lists every torrent; filter and fall back if a client holds thousands.
        let entries: Vec<Entry> = self.get_json("api/v2/torrents/info", &[], cookie).await?;
        Ok(entries
            .into_iter()
            .filter_map(|entry| {
                let hash = hashes
                    .iter()
                    .find(|hash| is_torrent(&entry.infohash_v1, &entry.hash, hash))?;
                Some((hash.clone(), entry.percent()))
            })
            .collect())
    }

    async fn files(&self, hash: &InfoHash) -> Result<Vec<DownloadedFile>, CoreError> {
        let cookie = self.login().await.map_err(|()| CoreError::TorrentClient)?;
        let torrents: Vec<InfoEntry> = self
            .get_json("api/v2/torrents/info", &[], cookie.clone())
            .await?;
        let torrent = torrents
            .into_iter()
            .find(|torrent| is_torrent(&torrent.infohash_v1, &torrent.hash, hash))
            .ok_or(CoreError::TorrentClient)?;
        let save_path = Some(PathBuf::from(torrent.save_path))
            .filter(|path| path.is_absolute())
            .ok_or(CoreError::TorrentClient)?;
        let listed: Vec<ListedFile> = self
            .get_json("api/v2/torrents/files", &[("hash", &torrent.hash)], cookie)
            .await?;
        listed
            .into_iter()
            .filter(|file| file.progress >= 1.0)
            .map(|file| {
                let name = PathBuf::from(file.name);
                let safe = !name.as_os_str().is_empty()
                    && name
                        .components()
                        .all(|part| matches!(part, Component::Normal(_)));
                safe.then(|| DownloadedFile {
                    path: save_path.join(&name),
                    name,
                    size: file.size,
                })
                .ok_or(CoreError::TorrentClient)
            })
            .collect()
    }
}

#[derive(Deserialize)]
struct InfoEntry {
    hash: String,
    #[serde(default)]
    infohash_v1: String,
    save_path: String,
}

#[derive(Deserialize)]
struct ListedFile {
    name: String,
    size: u64,
    progress: f64,
}

#[derive(Deserialize)]
struct Entry {
    hash: String,
    #[serde(default)]
    infohash_v1: String,
    progress: f64,
}

impl Entry {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=100 first"
    )]
    fn percent(&self) -> u8 {
        (self.progress * 100.0).floor().clamp(0.0, 100.0) as u8
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use entertainarr_core::DownloadLink;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;
    use tokio::time::timeout;

    use super::*;

    const STEP: Duration = Duration::from_secs(5);
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const E: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    const F: &str = "ffffffffffffffffffffffffffffffffffffffff";
    const MAGNET: &str = "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&dn=a";
    const LOGIN: &str = "/api/v2/auth/login";
    const ADD: &str = "/api/v2/torrents/add";
    const CREDS: Option<(&str, &str)> = Some(("alice", "hunter2"));

    enum Reply {
        Send(Vec<u8>),
        Close,
        Hang,
    }

    struct Request {
        head: String,
        body: Vec<u8>,
    }

    impl Request {
        fn target(&self) -> &str {
            self.head.split_whitespace().nth(1).expect("target")
        }

        fn header(&self, name: &str) -> Option<&str> {
            self.head.lines().skip(1).find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name).then_some(value.trim())
            })
        }

        fn body(&self) -> String {
            String::from_utf8_lossy(&self.body).into_owned()
        }
    }

    struct Stub {
        base_url: String,
        seen: Arc<Mutex<Vec<Request>>>,
        task: JoinHandle<()>,
    }

    async fn within<T>(fut: impl Future<Output = T>) -> T {
        timeout(STEP, fut).await.expect("timed out")
    }

    async fn read_request(stream: &mut TcpStream) -> Request {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let (head, mut body) = loop {
            let n = within(stream.read(&mut chunk)).await.expect("read");
            assert!(n > 0, "closed before the end of the headers");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break (
                    String::from_utf8(buf[..end].to_vec()).expect("utf8"),
                    buf[end + 4..].to_vec(),
                );
            }
        };
        let mut request = Request {
            head,
            body: Vec::new(),
        };
        let length: usize = request
            .header("content-length")
            .map_or(0, |value| value.parse().expect("length"));
        while body.len() < length {
            let n = within(stream.read(&mut chunk)).await.expect("read");
            body.extend_from_slice(&chunk[..n]);
        }
        request.body = body;
        request
    }

    /// Serves the scripted replies in order, then records any further connection and drops it.
    async fn serve(listener: TcpListener, replies: Vec<Reply>, seen: Arc<Mutex<Vec<Request>>>) {
        let mut open = Vec::new();
        let mut replies = replies.into_iter();
        loop {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let request = read_request(&mut stream).await;
            seen.lock().expect("lock").push(request);
            match replies.next() {
                Some(Reply::Send(bytes)) => {
                    stream.write_all(&bytes).await.expect("write");
                }
                Some(Reply::Hang) => open.push(stream),
                Some(Reply::Close) | None => {}
            }
        }
    }

    async fn stub(replies: Vec<Reply>) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn(serve(listener, replies, Arc::clone(&seen)));
        Stub {
            base_url,
            seen,
            task,
        }
    }

    impl Stub {
        fn client(&self, credentials: Option<(&str, &str)>) -> QBittorrent {
            QBittorrent::new(&self.base_url, credentials).expect("client")
        }

        fn finish(self) -> Vec<Request> {
            self.task.abort();
            std::mem::take(&mut *self.seen.lock().expect("lock"))
        }
    }

    fn http(status: &str, headers: &str, body: &str) -> Reply {
        Reply::Send(
            format!(
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                body.len()
            )
            .into_bytes(),
        )
    }

    fn ok(body: &str) -> Reply {
        http("200 OK", "", body)
    }

    fn login_ok() -> Reply {
        http(
            "200 OK",
            "Set-Cookie: QBT_SID_8080=abc; HttpOnly; path=/\r\n",
            "Ok.",
        )
    }

    fn magnet() -> Torrent {
        Torrent {
            hash: InfoHash::parse(A).expect("hash"),
            source: TorrentSource::Magnet(DownloadLink::new(MAGNET)),
        }
    }

    async fn closed_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    }

    #[tokio::test]
    async fn add_logs_in_then_adds_the_link() {
        let stub = stub(vec![login_ok(), ok("Ok.")]).await;
        within(stub.client(CREDS).add(&magnet()))
            .await
            .expect("add");
        let seen = stub.finish();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].target(), LOGIN);
        assert_eq!(seen[0].body(), "username=alice&password=hunter2");
        assert_eq!(seen[1].target(), ADD);
        assert_eq!(seen[1].header("cookie"), Some("QBT_SID_8080=abc"));
        let link = format!("magnet%3A%3Fxt%3Durn%3Abtih%3A{A}%26dn%3Da");
        assert_eq!(seen[1].body(), format!("urls={link}"));
    }

    #[tokio::test]
    async fn without_credentials_add_sends_no_login_and_no_cookie() {
        let stub = stub(vec![ok("Ok.")]).await;
        let result = within(stub.client(None).add(&magnet())).await;
        let seen = stub.finish();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].target(), ADD);
        assert_eq!(seen[0].header("cookie"), None);
        result.expect("add");
    }

    #[tokio::test]
    async fn without_credentials_progress_sends_no_login() {
        let stub = stub(vec![ok("[]")]).await;
        let hashes = [InfoHash::parse(A).expect("hash")];
        let result = within(stub.client(None).progress(&hashes)).await;
        let seen = stub.finish();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].target(), "/api/v2/torrents/info");
        assert_eq!(seen[0].header("cookie"), None);
        result.expect("progress");
    }

    #[tokio::test]
    async fn torrent_file_is_uploaded_as_multipart() {
        let bytes = b"d4:infod4:name1:aee\x00\xff".to_vec();
        let torrent = Torrent {
            hash: InfoHash::parse(A).expect("hash"),
            source: TorrentSource::File(bytes.clone()),
        };
        let stub = stub(vec![ok("Ok.")]).await;
        within(stub.client(None).add(&torrent)).await.expect("add");
        let seen = stub.finish();
        let content_type = seen[0].header("content-type").expect("content type");
        assert!(
            content_type.starts_with("multipart/form-data"),
            "{content_type}"
        );
        let body = String::from_utf8_lossy(&seen[0].body).into_owned();
        assert!(
            body.contains(r#"name="torrents"; filename="episode.torrent""#),
            "{body}"
        );
        assert!(body.contains("application/x-bittorrent"), "{body}");
        assert!(seen[0].body.windows(bytes.len()).any(|w| w == bytes));
        assert!(!body.contains("urls"), "{body}");
    }

    #[tokio::test]
    async fn failed_login_makes_no_add() {
        let cookie = "Set-Cookie: SID=abc\r\n";
        let replies = [
            http("200 OK", cookie, "Fails."),
            http("403 Forbidden", cookie, "Forbidden"),
            http("200 OK", "Set-Cookie: garbage\r\n", "Ok."),
            ok("Ok."),
        ];
        for reply in replies {
            let stub = stub(vec![reply]).await;
            let result = within(stub.client(CREDS).add(&magnet())).await;
            assert_eq!(result, Err(AddError::Rejected));
            assert_eq!(stub.finish().len(), 1);
        }
    }

    #[tokio::test]
    async fn add_outcomes_map_to_rejected_or_unknown() {
        let found = http("302 Found", "Location: /elsewhere\r\n", "");
        let rows = [
            (ok("Fails."), Err(AddError::Rejected)),
            (http("500 Error", "", "boom"), Err(AddError::Rejected)),
            (found, Err(AddError::Rejected)),
            (Reply::Close, Err(AddError::Unknown)),
            (ok("Ok."), Ok(())),
        ];
        for (reply, expected) in rows {
            let stub = stub(vec![reply]).await;
            let result = within(stub.client(None).add(&magnet())).await;
            assert_eq!(result, expected);
            stub.finish();
        }
    }

    #[tokio::test]
    async fn unreachable_client_rejects_the_add() {
        let client = QBittorrent::new(&closed_url().await, None).expect("client");
        assert_eq!(within(client.add(&magnet())).await, Err(AddError::Rejected));
    }

    #[tokio::test]
    async fn hung_client_times_out() {
        let stub = stub(vec![Reply::Hang, Reply::Hang]).await;
        let client = QBittorrent::with_timeout(&stub.base_url, None, Duration::from_millis(200))
            .expect("client");
        assert_eq!(within(client.add(&magnet())).await, Err(AddError::Unknown));
        let hashes = [InfoHash::parse(A).expect("hash")];
        let result = within(client.progress(&hashes)).await;
        assert!(matches!(result, Err(CoreError::TorrentClient)));
        stub.finish();
    }

    #[tokio::test]
    async fn progress_is_floored_percent_by_lowercase_hash() {
        let reply = format!(
            r#"[{{"hash":"{a}","progress":0.426}},{{"hash":"{b}","progress":0.999}},{{"hash":"{c}","progress":1.0}},{{"hash":"{d}","progress":0.5}},{{"hash":"{E}","progress":-0.5}},{{"hash":"{F}","progress":1.5}}]"#,
            a = A,
            b = B.to_uppercase(),
            c = C,
            d = "d".repeat(40),
        );
        let stub = stub(vec![ok(&reply)]).await;
        let hashes: Vec<_> = [A, B, C, E, F]
            .map(str::to_uppercase)
            .iter()
            .map(|hash| InfoHash::parse(hash).expect("hash"))
            .collect();
        let found = within(stub.client(None).progress(&hashes))
            .await
            .expect("progress");
        let expected = [(A, 42), (B, 99), (C, 100), (E, 0), (F, 100)]
            .map(|(hash, percent)| (InfoHash::parse(hash).expect("hash"), percent));
        assert_eq!(found, expected);
        stub.finish();
    }

    #[tokio::test]
    async fn hybrid_torrent_is_reported_under_its_v1_hash() {
        let reply = format!(r#"[{{"hash":"{B}","infohash_v1":"{A}","progress":0.5}}]"#);
        let stub = stub(vec![ok(&reply)]).await;
        let hashes = [InfoHash::parse(A).expect("hash")];
        let found = within(stub.client(None).progress(&hashes))
            .await
            .expect("progress");
        assert_eq!(found, [(InfoHash::parse(A).expect("hash"), 50)]);
        assert_eq!(stub.finish()[0].target(), "/api/v2/torrents/info");
    }

    #[tokio::test]
    async fn no_hashes_makes_no_request() {
        let stub = stub(vec![]).await;
        let result = within(stub.client(CREDS).progress(&[])).await;
        assert!(stub.finish().is_empty());
        assert_eq!(result.expect("progress"), Vec::new());
    }

    #[tokio::test]
    async fn redirect_is_not_followed_and_carries_nothing() {
        let other = stub(vec![]).await;
        let location = format!("Location: {}/elsewhere\r\n", other.base_url);
        let stub = stub(vec![login_ok(), http("302 Found", &location, "")]).await;
        let result = within(stub.client(CREDS).add(&magnet())).await;
        assert!(other.finish().is_empty());
        assert_eq!(stub.finish().len(), 2);
        assert_eq!(result, Err(AddError::Rejected));
    }

    #[tokio::test]
    async fn secrets_stay_out_of_errors_and_debug() {
        let stub = stub(vec![
            login_ok(),
            http("500 Error", "", "boom"),
            login_ok(),
            http("500 Error", "", "boom"),
        ])
        .await;
        let client = stub.client(CREDS);
        let hashes = [InfoHash::parse(A).expect("hash")];
        let add = within(client.add(&magnet())).await.expect_err("add");
        let progress = within(client.progress(&hashes))
            .await
            .expect_err("progress");
        let invalid = QBittorrent::new("http://hunter2-host:99999", CREDS).expect_err("url");
        for url in ["mailto:foo", "file:///x", "ftp://host/"] {
            let result = QBittorrent::new(url, None);
            assert!(matches!(result, Err(Error::InvalidUrl)), "{url}");
        }
        let texts = [
            format!("{client:?}"),
            format!("{add} {add:?}"),
            format!("{progress} {progress:?}"),
            format!("{invalid} {invalid:?}"),
        ];
        for text in texts {
            for secret in [
                "hunter2",
                "alice",
                "QBT_SID_8080=abc",
                stub.base_url.as_str(),
            ] {
                assert!(!text.contains(secret), "{secret} in {text}");
            }
        }
        stub.finish();
    }

    fn info(save_path: &str) -> Reply {
        ok(&format!(r#"[{{"hash":"{A}","save_path":"{save_path}"}}]"#))
    }

    fn listing(files: &[(&str, u64, f64)]) -> Reply {
        let rows: Vec<_> = files
            .iter()
            .map(|(name, size, progress)| {
                format!(r#"{{"name":"{name}","size":{size},"progress":{progress}}}"#)
            })
            .collect();
        ok(&format!("[{}]", rows.join(",")))
    }

    async fn files_of(
        stub: &Stub,
        credentials: Option<(&str, &str)>,
    ) -> Result<Vec<DownloadedFile>, CoreError> {
        let hash = InfoHash::parse(A).expect("hash");
        within(stub.client(credentials).files(&hash)).await
    }

    #[tokio::test]
    async fn files_are_listed_under_the_save_path_with_one_login() {
        let stub = stub(vec![
            login_ok(),
            info("/data/dl"),
            listing(&[("show/ep.mkv", 7, 1.0), ("ep.srt", 3, 1.0)]),
        ])
        .await;
        let found = files_of(&stub, CREDS).await.expect("files");
        let seen = stub.finish();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].target(), LOGIN);
        assert_eq!(seen[1].target(), "/api/v2/torrents/info");
        assert_eq!(seen[2].target(), format!("/api/v2/torrents/files?hash={A}"));
        for request in &seen[1..] {
            assert_eq!(request.header("cookie"), Some("QBT_SID_8080=abc"));
        }
        let file = |name: &str, size| DownloadedFile {
            name: PathBuf::from(name),
            path: Path::new("/data/dl").join(name),
            size,
        };
        assert_eq!(found, [file("show/ep.mkv", 7), file("ep.srt", 3)]);
    }

    #[tokio::test]
    async fn files_of_a_hybrid_torrent_are_read_by_its_torrent_id() {
        let reply = format!(r#"[{{"hash":"{B}","infohash_v1":"{A}","save_path":"/data/dl"}}]"#);
        let stub = stub(vec![ok(&reply), listing(&[("a.mkv", 1, 1.0)])]).await;
        let found = files_of(&stub, None).await.expect("files");
        let seen = stub.finish();
        assert_eq!(seen[1].target(), format!("/api/v2/torrents/files?hash={B}"));
        assert_eq!(found.len(), 1);
    }

    #[tokio::test]
    async fn unfinished_files_are_left_out() {
        let stub = stub(vec![
            info("/data/dl"),
            listing(&[("a.mkv", 1, 0.99), ("b.mkv", 2, 1.0)]),
        ])
        .await;
        let found = files_of(&stub, None).await.expect("files");
        stub.finish();
        let names: Vec<_> = found.iter().map(|file| file.name.clone()).collect();
        assert_eq!(names, [PathBuf::from("b.mkv")]);
    }

    #[tokio::test]
    async fn file_name_that_is_empty_or_leaves_the_save_path_is_an_error() {
        for name in ["", "../x.mkv", "/etc/x.mkv"] {
            let stub = stub(vec![info("/data/dl"), listing(&[(name, 1, 1.0)])]).await;
            let result = files_of(&stub, None).await;
            stub.finish();
            assert!(matches!(result, Err(CoreError::TorrentClient)), "{name:?}");
        }
    }

    #[tokio::test]
    async fn unknown_hash_relative_save_path_or_failed_request_is_an_error() {
        let rows = [
            vec![ok("[]"), listing(&[("a.mkv", 1, 1.0)])],
            vec![info("rel"), listing(&[("a.mkv", 1, 1.0)])],
            vec![info("/data/dl"), http("404 Not Found", "", "[]")],
            vec![info("/data/dl"), ok("not json")],
            vec![
                ok(&format!(r#"[{{"hash":"{B}","save_path":"/data/dl"}}]"#)),
                listing(&[("a.mkv", 1, 1.0)]),
            ],
        ];
        for (row, replies) in rows.into_iter().enumerate() {
            let stub = stub(replies).await;
            let result = files_of(&stub, None).await;
            stub.finish();
            assert!(matches!(result, Err(CoreError::TorrentClient)), "row {row}");
        }
    }

    #[tokio::test]
    async fn without_credentials_files_sends_no_login() {
        let stub = stub(vec![info("/data/dl"), listing(&[])]).await;
        let result = files_of(&stub, None).await;
        let seen = stub.finish();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].target(), "/api/v2/torrents/info");
        assert_eq!(seen[0].header("cookie"), None);
        assert_eq!(seen[1].header("cookie"), None);
        assert_eq!(result.expect("files"), Vec::new());
    }
}
