//! Library adapter: copies files into a folder on disk, never leaving a partial file, and lists its
//! Show folders.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

mod nfo;

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Permissions};
use std::io::{self, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use entertainarr_core::{
    Error, Library, LibraryPath, ScanRefusal, ShowFolder, ShowFolders, TagReader, TrackTags, TvdbId,
};
use lofty::config::ParseOptions;
use lofty::prelude::{Accessor, TaggedFileExt};
use lofty::probe::Probe;
use tempfile::{Builder, NamedTempFile};

const NOT_A_FILE: &str = "the download's file is not a regular file";
const MISSING_ROOT: &str = "the Library folder is missing";
const INTERRUPTED: &str = "the copy was interrupted";
const TAGS_INTERRUPTED: &str = "the tag read was interrupted";
const NFO_LIMIT: u64 = 256 * 1024;

/// The Library folder; it must already exist.
#[derive(Debug, Clone)]
pub struct DiskLibrary {
    root: PathBuf,
}

impl DiskLibrary {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

impl Library for DiskLibrary {
    async fn copy(&self, source: &Path, destination: &LibraryPath) -> Result<(), Error> {
        let root = self.root.clone();
        let source = source.to_path_buf();
        let destination = destination.clone();
        tokio::task::spawn_blocking(move || copy_blocking(&root, &source, &destination))
            .await
            .map_err(|_| Error::Library(INTERRUPTED.to_owned()))?
            .map_err(Error::Library)
    }
}

impl ShowFolders for DiskLibrary {
    async fn names(&self) -> Result<Vec<OsString>, Error> {
        let root = self.root.clone();
        scanning(move || names_blocking(&root)).await
    }

    async fn read(&self, name: &OsStr) -> Result<ShowFolder, Error> {
        let root = self.root.clone();
        let name = name.to_os_string();
        scanning(move || read_blocking(&root, &name)).await
    }
}

async fn scanning<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ScanRefusal> + Send + 'static,
) -> Result<T, Error> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or(Err(ScanRefusal::LibraryUnreadable))
        .map_err(Error::ScanRefused)
}

/// Follows a link, because the Admin may configure one as the root.
fn scan_root(root: &Path) -> Result<(), ScanRefusal> {
    match fs::metadata(root) {
        Ok(found) if found.is_dir() => Ok(()),
        Ok(_) => Err(ScanRefusal::LibraryMissing),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(ScanRefusal::LibraryMissing),
        Err(_) => Err(ScanRefusal::LibraryUnreadable),
    }
}

fn names_blocking(root: &Path) -> Result<Vec<OsString>, ScanRefusal> {
    scan_root(root)?;
    let unreadable = |_: io::Error| ScanRefusal::LibraryUnreadable;
    let mut names = Vec::new();
    for entry in fs::read_dir(root).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        // `file_type` follows no link.
        if entry.file_type().map_err(unreadable)?.is_dir() {
            names.push(entry.file_name());
        }
    }
    Ok(names)
}

fn read_blocking(root: &Path, name: &OsStr) -> Result<ShowFolder, ScanRefusal> {
    scan_root(root)?;
    let folder = root.join(name);
    match fs::symlink_metadata(&folder) {
        Ok(found) if found.is_dir() => {}
        Ok(_) => return Err(ScanRefusal::FolderMissing),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(ScanRefusal::FolderMissing),
        Err(_) => return Err(ScanRefusal::FolderUnreadable),
    }
    let files = files_below(&folder).map_err(|_| ScanRefusal::FolderUnreadable)?;
    let tvdb_id = nfo_id(&folder);
    Ok(ShowFolder { files, tvdb_id })
}

/// Any problem with the file means no id: the title can still match the folder.
fn nfo_id(folder: &Path) -> Option<TvdbId> {
    let path = folder.join("tvshow.nfo");
    regular_file(&path).ok()?;
    let mut limited = File::open(path).ok()?.take(NFO_LIMIT);
    let mut bytes = Vec::new();
    limited.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut text = text.as_ref();
    // A read stopped by the limit may end inside a number.
    if limited.limit() == 0 {
        text = text.trim_end_matches(|c: char| c.is_ascii_digit());
    }
    nfo::tvdb_id(text)
}

/// Paths relative to `folder`, without links, dot-named folders or `._` sidecar files.
fn files_below(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(parent) = pending.pop() {
        for entry in fs::read_dir(folder.join(&parent))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            let path = parent.join(&name);
            let name = name.as_encoded_bytes();
            if kind.is_dir() && !name.starts_with(b".") {
                pending.push(path);
            } else if kind.is_file() && !name.starts_with(b"._") {
                files.push(path);
            }
        }
    }
    Ok(files)
}

fn regular_file(path: &Path) -> Result<(), String> {
    // `symlink_metadata`: a symlink is refused, not followed.
    if !fs::symlink_metadata(path)
        .map_err(|e| os_text(&e))?
        .is_file()
    {
        return Err(NOT_A_FILE.to_owned());
    }
    Ok(())
}

fn copy_blocking(root: &Path, source: &Path, destination: &LibraryPath) -> Result<(), String> {
    regular_file(source)?;
    if !root.is_dir() {
        return Err(MISSING_ROOT.to_owned());
    }
    let reader = File::open(source).map_err(|e| os_text(&e))?;
    let mut parent = root.to_path_buf();
    let mut components: Vec<&str> = destination.components().collect();
    let file = components.pop().unwrap_or_default();
    // One level at a time: if the mount drops after the root check, the root is not recreated.
    for component in components {
        parent.push(component);
        if let Err(e) = fs::create_dir(&parent)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(os_text(&e));
        }
    }
    place(reader, &parent, &parent.join(file)).map_err(|e| os_text(&e))
}

/// Writes through a temporary file in `parent`, so `target` is replaced whole or not at all.
/// A failure drops the temporary file.
fn place(reader: impl Read, parent: &Path, target: &Path) -> io::Result<()> {
    let mut temp = Builder::new()
        .prefix(".entertainarr-")
        .tempfile_in(parent)?;
    write_whole(reader, &mut temp)?;
    // fchmod, so the process umask cannot narrow it.
    temp.as_file()
        .set_permissions(Permissions::from_mode(0o644))?;
    temp.persist(target).map_err(|e| e.error)?;
    Ok(())
}

fn write_whole(mut reader: impl Read, temp: &mut NamedTempFile) -> io::Result<()> {
    io::copy(&mut reader, temp.as_file_mut())?;
    temp.as_file().sync_all()
}

/// Reads track tags from local files with `lofty`, never writing them.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiskTags;

impl TagReader for DiskTags {
    async fn tags(&self, file: &Path) -> Result<TrackTags, Error> {
        let file = file.to_path_buf();
        tokio::task::spawn_blocking(move || tags_blocking(&file))
            .await
            .map_err(|_| Error::Library(TAGS_INTERRUPTED.to_owned()))?
            .map_err(Error::Library)
    }
}

/// Only a file that is not regular or cannot be opened is an error; a `lofty` failure reads as no tags.
fn tags_blocking(file: &Path) -> Result<TrackTags, String> {
    regular_file(file)?;
    let opened = File::open(file).map_err(|e| os_text(&e))?;
    let options = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(false);
    let probe = Probe::new(BufReader::new(opened)).options(options);
    let Ok(guessed) = probe.guess_file_type() else {
        return Ok(TrackTags::default());
    };
    let Ok(tagged) = guessed.read() else {
        return Ok(TrackTags::default());
    };
    let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) else {
        return Ok(TrackTags::default());
    };
    let title = tag
        .title()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty());
    Ok(TrackTags {
        title,
        track: tag.track().filter(|n| *n != 0),
        disc: tag.disk().filter(|n| *n != 0),
    })
}

/// The OS error text, or the error kind: neither carries a path.
fn os_text(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => io::Error::from_raw_os_error(code).to_string(),
        None => error.kind().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::time::SystemTime;

    use entertainarr_core::{Episode, EpisodeNumber, SeasonNumber, ShowSummary, TmdbId};

    use super::*;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        source: PathBuf,
        library: DiskLibrary,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let root = dir.path().join("library");
            fs::create_dir(&root).expect("root");
            let source = dir.path().join("download.mkv");
            fs::write(&source, b"new").expect("source");
            Self {
                library: DiskLibrary::new(root.clone()),
                _dir: dir,
                root,
                source,
            }
        }

        fn season(&self) -> PathBuf {
            self.root.join("Show").join("Season 01")
        }

        fn target(&self) -> PathBuf {
            self.season().join("Show - S01E01 - Pilot")
        }
    }

    fn destination() -> LibraryPath {
        let show = ShowSummary {
            id: TmdbId::new(7).expect("non-zero"),
            title: "Show".to_owned(),
            first_air_date: None,
            poster_url: None,
            origin_country: None,
        };
        let episode = Episode {
            season: SeasonNumber::new(1),
            number: EpisodeNumber::new(1),
            title: "Pilot".to_owned(),
            air_date: None,
        };
        LibraryPath::episode(&show, &episode)
    }

    fn names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .expect("read_dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    fn failing_reader() -> impl Read {
        io::repeat(7).take(1024).chain(FailingRead)
    }

    struct FailingRead;

    impl Read for FailingRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::Other.into())
        }
    }

    #[tokio::test]
    async fn copy_lands_under_the_root_with_folders_created() {
        let fx = Fixture::new();
        fx.library
            .copy(&fx.source, &destination())
            .await
            .expect("copy");
        assert_eq!(fs::read(fx.target()).expect("target"), b"new");
        let mode = fs::metadata(fx.target())
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
        assert_eq!(names(&fx.season()), ["Show - S01E01 - Pilot"]);
    }

    #[tokio::test]
    async fn existing_file_is_replaced_whole() {
        let fx = Fixture::new();
        fs::create_dir_all(fx.season()).expect("season");
        fs::write(fx.target(), b"old old old").expect("old");
        fx.library
            .copy(&fx.source, &destination())
            .await
            .expect("copy");
        assert_eq!(fs::read(fx.target()).expect("target"), b"new");
    }

    #[test]
    fn failure_mid_copy_leaves_neither_a_final_nor_a_temp_file() {
        let fx = Fixture::new();
        fs::create_dir_all(fx.season()).expect("season");
        assert!(place(failing_reader(), &fx.season(), &fx.target()).is_err());
        assert_eq!(names(&fx.season()), Vec::<String>::new());
    }

    #[test]
    fn failure_mid_copy_keeps_an_existing_final_file() {
        let fx = Fixture::new();
        fs::create_dir_all(fx.season()).expect("season");
        fs::write(fx.target(), b"old").expect("old");
        assert!(place(failing_reader(), &fx.season(), &fx.target()).is_err());
        assert_eq!(fs::read(fx.target()).expect("target"), b"old");
        assert_eq!(names(&fx.season()), ["Show - S01E01 - Pilot"]);
    }

    #[tokio::test]
    async fn source_that_is_not_a_regular_file_is_refused() {
        let fx = Fixture::new();
        let directory = fx.root.parent().expect("parent").join("a directory");
        fs::create_dir(&directory).expect("directory");
        let link = fx.root.parent().expect("parent").join("a link");
        symlink(&fx.source, &link).expect("symlink");
        for (row, source) in [("directory", directory), ("symlink", link)] {
            let err = fx.library.copy(&source, &destination()).await;
            assert_eq!(
                err.expect_err(row).to_string(),
                format!("Library write failed: {NOT_A_FILE}"),
                "{row}"
            );
            assert!(names(&fx.root).is_empty(), "{row}");
        }
    }

    #[tokio::test]
    async fn missing_root_is_an_error_and_is_not_created() {
        let fx = Fixture::new();
        fs::remove_dir(&fx.root).expect("remove root");
        let absent = fx.library.copy(&fx.source, &destination()).await;
        assert!(!fx.root.exists(), "absent");
        assert_eq!(
            absent.expect_err("absent").to_string(),
            format!("Library write failed: {MISSING_ROOT}")
        );
        fs::write(&fx.root, b"a file").expect("root file");
        let file = fx.library.copy(&fx.source, &destination()).await;
        assert_eq!(
            file.expect_err("file").to_string(),
            format!("Library write failed: {MISSING_ROOT}")
        );
        assert!(fx.root.is_file(), "file");
    }

    #[tokio::test]
    async fn error_message_names_no_path() {
        let fx = Fixture::new();
        fs::write(fx.root.join("Show"), b"not a folder").expect("blocker");
        let err = fx
            .library
            .copy(&fx.source, &destination())
            .await
            .expect_err("blocked");
        assert!(matches!(err, Error::Library(_)));
        let message = err.to_string();
        assert_eq!(
            message,
            "Library write failed: Not a directory (os error 20)"
        );
        assert!(!message.contains(fx.root.to_str().expect("utf8")));
        assert!(!message.contains("Show"));
    }

    #[test]
    fn error_without_an_os_code_is_reduced_to_its_kind() {
        let error = io::Error::other("/secret/path");
        assert_eq!(os_text(&error), "other error");
    }

    fn synchsafe(n: usize) -> [u8; 4] {
        let n = u32::try_from(n).expect("small");
        [21, 14, 7, 0].map(|shift| u8::try_from((n >> shift) & 0x7f).expect("masked"))
    }

    fn flac_block(last: bool, kind: u8, body: &[u8]) -> Vec<u8> {
        let len = u32::try_from(body.len()).expect("small").to_be_bytes();
        let mut block = vec![kind | if last { 0x80 } else { 0 }, len[1], len[2], len[3]];
        block.extend_from_slice(body);
        block
    }

    fn flac_with(comments: &[&str]) -> Vec<u8> {
        let rate_channels_bits: u64 = (44_100 << 44) | (1 << 41) | (15 << 36);
        let mut info = vec![0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0];
        info.extend_from_slice(&rate_channels_bits.to_be_bytes());
        info.extend_from_slice(&[0; 16]);
        let mut bytes = b"fLaC".to_vec();
        bytes.extend(flac_block(comments.is_empty(), 0, &info));
        if !comments.is_empty() {
            let mut body = 0_u32.to_le_bytes().to_vec();
            body.extend(u32::try_from(comments.len()).expect("small").to_le_bytes());
            for comment in comments {
                body.extend(u32::try_from(comment.len()).expect("small").to_le_bytes());
                body.extend_from_slice(comment.as_bytes());
            }
            bytes.extend(flac_block(true, 4, &body));
        }
        bytes
    }

    fn mpeg_frame() -> Vec<u8> {
        let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
        frame.resize(417, 0);
        frame
    }

    // The fixtures carry no real audio, so they read only with property reading off.
    fn mp3_with(frames: &[(&str, &str)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (id, text) in frames {
            body.extend_from_slice(id.as_bytes());
            body.extend(synchsafe(text.len() + 1));
            body.extend_from_slice(&[0, 0, 3]);
            body.extend_from_slice(text.as_bytes());
        }
        let mut bytes = b"ID3\x04\x00\x00".to_vec();
        bytes.extend(synchsafe(body.len()));
        bytes.extend(body);
        bytes.extend(mpeg_frame());
        bytes
    }

    fn id3v1_only(title: &str) -> Vec<u8> {
        let mut tag = b"TAG".to_vec();
        tag.extend_from_slice(title.as_bytes());
        tag.resize(33, 0);
        tag.resize(127, 0);
        tag.push(255);
        let mut bytes = mpeg_frame();
        bytes.extend(tag);
        bytes
    }

    async fn read(bytes: &[u8]) -> TrackTags {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("track");
        fs::write(&path, bytes).expect("write");
        DiskTags.tags(&path).await.expect("tags")
    }

    fn tags(title: Option<&str>, track: Option<u32>, disc: Option<u32>) -> TrackTags {
        TrackTags {
            title: title.map(str::to_owned),
            track,
            disc,
        }
    }

    #[tokio::test]
    async fn flac_tags_give_title_track_and_disc() {
        let flac = flac_with(&["TITLE=Airbag", "TRACKNUMBER=1", "DISCNUMBER=2"]);
        assert_eq!(read(&flac).await, tags(Some("Airbag"), Some(1), Some(2)));
    }

    #[tokio::test]
    async fn mp3_track_of_a_total_gives_the_track_number() {
        let mp3 = mp3_with(&[
            ("TIT2", "Paranoid Android"),
            ("TRCK", "3/12"),
            ("TPOS", "1/2"),
        ]);
        assert_eq!(
            read(&mp3).await,
            tags(Some("Paranoid Android"), Some(3), Some(1))
        );
    }

    #[tokio::test]
    async fn file_without_readable_tags_reads_as_none() {
        let mut garbage = b"fLaC".to_vec();
        garbage.extend_from_slice(&[0xff; 12]);
        let rows: [(&str, Vec<u8>); 4] = [
            ("no tag", flac_with(&[])),
            ("unknown type", b"not audio at all".to_vec()),
            ("empty", Vec::new()),
            ("unparsable", garbage),
        ];
        for (row, bytes) in rows {
            assert_eq!(read(&bytes).await, TrackTags::default(), "{row}");
        }
    }

    #[tokio::test]
    async fn blank_title_and_zero_numbers_read_as_none() {
        let blank = flac_with(&["TITLE=   ", "TRACKNUMBER=0", "DISCNUMBER=0"]);
        assert_eq!(read(&blank).await, TrackTags::default());
        let padded = flac_with(&["TITLE=  Airbag ", "TRACKNUMBER=10", "DISCNUMBER=1"]);
        assert_eq!(read(&padded).await, tags(Some("Airbag"), Some(10), Some(1)));
    }

    #[tokio::test]
    async fn tags_beyond_the_primary_one_are_read() {
        let found = read(&id3v1_only("Karma Police")).await;
        assert_eq!(found.title.as_deref(), Some("Karma Police"));
    }

    #[tokio::test]
    async fn missing_file_is_a_library_error_without_its_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let err = DiskTags
            .tags(&dir.path().join("gone.flac"))
            .await
            .expect_err("missing");
        let Error::Library(message) = err else {
            unreachable!("expected a Library error");
        };
        assert_eq!(message, "No such file or directory (os error 2)");
        assert!(!message.contains(dir.path().to_str().expect("utf8")));
        assert!(!message.contains("gone"));
    }

    #[tokio::test]
    async fn tags_of_something_other_than_a_regular_file_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let directory = dir.path().join("a directory");
        fs::create_dir(&directory).expect("directory");
        let target = dir.path().join("target.flac");
        fs::write(&target, flac_with(&["TITLE=Airbag"])).expect("target");
        let link = dir.path().join("a link");
        symlink(&target, &link).expect("symlink");
        for (row, file) in [("directory", directory), ("symlink", link)] {
            let err = DiskTags.tags(&file).await.expect_err(row);
            let Error::Library(message) = err else {
                unreachable!("{row}: expected a Library error");
            };
            assert_eq!(message, NOT_A_FILE, "{row}");
        }
    }

    fn put(root: &Path, file: impl AsRef<Path>) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("folders");
        fs::write(path, b"video").expect("file");
    }

    async fn folder_names(library: &DiskLibrary) -> Vec<OsString> {
        let mut names = library.names().await.expect("names");
        names.sort();
        names
    }

    async fn files(library: &DiskLibrary, name: impl AsRef<OsStr>) -> Vec<PathBuf> {
        let mut files = library.read(name.as_ref()).await.expect("read").files;
        files.sort();
        files
    }

    fn refusal<T: std::fmt::Debug>(result: Result<T, Error>) -> ScanRefusal {
        match result {
            Err(Error::ScanRefused(refusal)) => refusal,
            other => unreachable!("expected a refusal, got {other:?}"),
        }
    }

    struct Locked(PathBuf);

    impl Drop for Locked {
        fn drop(&mut self) {
            fs::set_permissions(&self.0, Permissions::from_mode(0o755)).expect("unlock");
        }
    }

    /// Mode 000 until dropped; `None` when the process can open the path anyway, as root does.
    fn lock(path: PathBuf) -> Option<Locked> {
        fs::set_permissions(&path, Permissions::from_mode(0o000)).expect("lock");
        let locked = Locked(path);
        File::open(&locked.0).is_err().then_some(locked)
    }

    type Tree = BTreeMap<PathBuf, (Option<Vec<u8>>, SystemTime, u32)>;

    fn tree(path: &Path, found: &mut Tree) {
        let metadata = fs::symlink_metadata(path).expect("metadata");
        let contents = metadata
            .is_file()
            .then(|| fs::read(path).expect("contents"));
        let modified = metadata.modified().expect("mtime");
        let mode = metadata.permissions().mode();
        found.insert(path.to_path_buf(), (contents, modified, mode));
        if metadata.is_dir() {
            for entry in fs::read_dir(path).expect("read_dir") {
                tree(&entry.expect("entry").path(), found);
            }
        }
    }

    #[tokio::test]
    async fn listing_changes_nothing_on_disk() {
        let fx = Fixture::new();
        put(&fx.root, "Show/Season 01/a.mkv");
        put(&fx.root, "Show/tvshow.nfo");
        let mut before = Tree::new();
        tree(&fx.root, &mut before);
        // So that a write moves an mtime even on a coarse filesystem clock.
        std::thread::sleep(std::time::Duration::from_millis(20));
        folder_names(&fx.library).await;
        files(&fx.library, "Show").await;
        let mut after = Tree::new();
        tree(&fx.root, &mut after);
        assert_eq!(after, before);
    }

    #[tokio::test]
    async fn media_files_are_not_opened() {
        let fx = Fixture::new();
        put(&fx.root, "Show/a.mkv");
        let Some(_locked) = lock(fx.root.join("Show/a.mkv")) else {
            return;
        };
        assert_eq!(files(&fx.library, "Show").await, [Path::new("a.mkv")]);
    }

    #[tokio::test]
    async fn links_are_not_followed() {
        let fx = Fixture::new();
        let dir = fx.root.parent().expect("parent");
        put(dir, "outside/outside.mkv");
        put(&fx.root, "Show/real.mkv");
        symlink(dir.join("outside"), fx.root.join("Linked Show")).expect("show link");
        symlink(dir.join("outside"), fx.root.join("Show/Season 01")).expect("folder link");
        symlink(&fx.source, fx.root.join("Show/linked.mkv")).expect("file link");
        assert_eq!(folder_names(&fx.library).await, ["Show"]);
        assert_eq!(files(&fx.library, "Show").await, [Path::new("real.mkv")]);

        symlink(&fx.root, dir.join("linked root")).expect("root link");
        let linked = DiskLibrary::new(dir.join("linked root"));
        assert_eq!(folder_names(&linked).await, ["Show"]);
        assert_eq!(files(&linked, "Show").await, [Path::new("real.mkv")]);
    }

    #[tokio::test]
    async fn dot_named_shows_and_videos_are_listed() {
        let fx = Fixture::new();
        for file in [
            ".hack sign/.S01E01.mkv",
            ".hack sign/.Trash/a.mkv",
            ".hack sign/._a.mkv",
            ".hack sign/Season 01/.Trash/b.mkv",
            ".hack sign/Season 01/._b.mkv",
            "loose.mkv",
        ] {
            put(&fx.root, file);
        }
        assert_eq!(folder_names(&fx.library).await, [".hack sign"]);
        assert_eq!(
            files(&fx.library, ".hack sign").await,
            [Path::new(".S01E01.mkv")]
        );
    }

    #[tokio::test]
    async fn one_unreadable_season_makes_the_folder_unreadable() {
        let fx = Fixture::new();
        put(&fx.root, "Show/Season 01/a.mkv");
        put(&fx.root, "Show/Season 02/b.mkv");
        let Some(_locked) = lock(fx.root.join("Show/Season 02")) else {
            return;
        };
        let read = fx.library.read(OsStr::new("Show")).await;
        assert_eq!(refusal(read), ScanRefusal::FolderUnreadable);
    }

    #[tokio::test]
    async fn deeply_nested_files_are_listed() {
        let fx = Fixture::new();
        // Not UTF-8: names must come back byte for byte.
        let show = OsStr::from_bytes(b"Show \xff");
        let video = Path::new("1/2/3/4/5/6/7/8/9/10/11/12").join(OsStr::from_bytes(b"\xfe.mkv"));
        put(&fx.root.join(show), &video);
        assert_eq!(folder_names(&fx.library).await, [show]);
        assert_eq!(files(&fx.library, show).await, [video]);
    }

    #[tokio::test]
    async fn a_folder_that_is_absent_a_link_or_a_file_is_missing() {
        let fx = Fixture::new();
        put(&fx.root, "Show/a.mkv");
        put(&fx.root, "a file");
        symlink(fx.root.join("Show"), fx.root.join("a link")).expect("symlink");
        for name in ["absent", "a link", "a file"] {
            let read = fx.library.read(OsStr::new(name)).await;
            assert_eq!(refusal(read), ScanRefusal::FolderMissing, "{name}");
        }
        fs::remove_dir_all(&fx.root).expect("remove root");
        let read = fx.library.read(OsStr::new("Show")).await;
        assert_eq!(refusal(read), ScanRefusal::LibraryMissing);
    }

    #[tokio::test]
    async fn missing_or_unreadable_root_is_refused() {
        let fx = Fixture::new();
        let dir = fx.root.parent().expect("parent");
        symlink(dir.join("nowhere"), dir.join("dangling")).expect("symlink");
        for (row, root) in [
            ("absent", dir.join("absent")),
            ("dangling link", dir.join("dangling")),
            ("file", fx.source.clone()),
        ] {
            let names = DiskLibrary::new(root).names().await;
            assert_eq!(refusal(names), ScanRefusal::LibraryMissing, "{row}");
        }

        if let Some(_locked) = lock(fx.root.clone()) {
            let names = fx.library.names().await;
            assert_eq!(refusal(names), ScanRefusal::LibraryUnreadable, "locked");
        }
        put(dir, "parent/root/Show/a.mkv");
        if let Some(_locked) = lock(dir.join("parent")) {
            let names = DiskLibrary::new(dir.join("parent/root")).names().await;
            assert_eq!(refusal(names), ScanRefusal::LibraryUnreadable, "behind");
        }
    }

    #[tokio::test]
    async fn an_unreadable_show_folder_is_unreadable() {
        let fx = Fixture::new();
        put(&fx.root, "Show/a.mkv");
        if let Some(_locked) = lock(fx.root.join("Show")) {
            let read = fx.library.read(OsStr::new("Show")).await;
            assert_eq!(refusal(read), ScanRefusal::FolderUnreadable, "locked");
        }
        // Names list at 0444, but nothing below the root can be looked up.
        fs::set_permissions(&fx.root, Permissions::from_mode(0o444)).expect("lock");
        let _locked = Locked(fx.root.clone());
        if fs::symlink_metadata(fx.root.join("Show")).is_err() {
            let read = fx.library.read(OsStr::new("Show")).await;
            assert_eq!(refusal(read), ScanRefusal::FolderUnreadable, "behind");
        }
    }

    async fn read_show(library: &DiskLibrary) -> ShowFolder {
        library.read(OsStr::new("Show")).await.expect("read")
    }

    const NFO: &[u8] = br#"<uniqueid type="tvdb">121361</uniqueid>"#;

    #[tokio::test]
    async fn the_folder_nfo_gives_the_tvdb_id() {
        let latin_1 = [b"<title>Caf\xe9</title>".as_slice(), NFO].concat();
        let long = [NFO, &vec![b' '; 300 * 1024]].concat();
        let url = b"https://www.thetvdb.com/?tab=series&id=121361";
        let last = [&vec![b' '; 256 * 1024 - NFO.len()], NFO].concat();
        let rows: [(&str, &[u8]); 5] = [
            ("plain", NFO),
            ("latin-1", &latin_1),
            ("long", &long),
            ("URL, no newline", url),
            ("ends at the limit", &last),
        ];
        for (row, nfo) in rows {
            let fx = Fixture::new();
            put(&fx.root, "Show/a.mkv");
            fs::write(fx.root.join("Show/tvshow.nfo"), nfo).expect("nfo");
            let id = read_show(&fx.library).await.tvdb_id;
            assert_eq!(id, TvdbId::new(121_361), "{row}");
        }
    }

    #[tokio::test]
    async fn unusable_nfo_gives_no_id() {
        let utf_16: Vec<u8> = NFO.iter().flat_map(|byte| [*byte, 0]).collect();
        let late = [&vec![b' '; 256 * 1024], NFO].concat();
        let url = b"thetvdb.com/?tab=series&id=121361";
        // The limit falls after the second digit.
        let cut = [&vec![b' '; 256 * 1024 - (url.len() - 4)], url.as_slice()].concat();
        let rows = "absent nested link directory locked utf-16 late cut";
        for row in rows.split(' ') {
            let fx = Fixture::new();
            put(&fx.root, "Show/Season 01/a.mkv");
            let nfo = fx.root.join("Show/tvshow.nfo");
            let write = |path: &Path, bytes: &[u8]| fs::write(path, bytes).expect("nfo");
            let mut locked = None;
            match row {
                "nested" => write(&fx.root.join("Show/Season 01/tvshow.nfo"), NFO),
                "link" => {
                    write(&fx.source, NFO);
                    symlink(&fx.source, &nfo).expect("link");
                }
                "directory" => fs::create_dir(&nfo).expect("directory"),
                "locked" => {
                    write(&nfo, NFO);
                    locked = lock(nfo.clone());
                    if locked.is_none() {
                        continue;
                    }
                }
                "utf-16" => write(&nfo, &utf_16),
                "late" => write(&nfo, &late),
                "cut" => write(&nfo, &cut),
                _ => {}
            }
            let read = fx.library.read(OsStr::new("Show")).await.expect(row);
            assert_eq!(read.tvdb_id, None, "{row}");
            assert!(
                read.files.contains(&PathBuf::from("Season 01/a.mkv")),
                "{row}"
            );
            let in_folder = usize::from(!matches!(row, "absent" | "link" | "directory"));
            assert_eq!(read.files.len(), 1 + in_folder, "{row}");
            drop(locked);
        }
    }

    #[tokio::test]
    async fn only_regular_files_and_real_folders_are_listed() {
        let fx = Fixture::new();
        put(&fx.root, "Show/a.mkv");
        let _in_root = UnixListener::bind(fx.root.join("socket")).expect("socket");
        let _in_show = UnixListener::bind(fx.root.join("Show/s.mkv")).expect("socket");
        assert_eq!(folder_names(&fx.library).await, ["Show"]);
        assert_eq!(files(&fx.library, "Show").await, [Path::new("a.mkv")]);
    }
}
