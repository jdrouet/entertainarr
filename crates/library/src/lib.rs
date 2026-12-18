//! Library adapter: copies files into a folder on disk, never leaving a partial file.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::fs::{self, File, Permissions};
use std::io::{self, BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use entertainarr_core::{Error, Library, LibraryPath, TagReader, TrackTags};
use lofty::config::ParseOptions;
use lofty::prelude::{Accessor, TaggedFileExt};
use lofty::probe::Probe;
use tempfile::{Builder, NamedTempFile};

const NOT_A_FILE: &str = "the download's file is not a regular file";
const MISSING_ROOT: &str = "the Library folder is missing";
const INTERRUPTED: &str = "the copy was interrupted";
const TAGS_INTERRUPTED: &str = "the tag read was interrupted";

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
    use std::os::unix::fs::symlink;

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
}
