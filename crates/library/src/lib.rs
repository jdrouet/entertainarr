//! Library adapter: copies files into a folder on disk, never leaving a partial file.
#![cfg_attr(
    test,
    expect(clippy::expect_used, reason = "a failed expect is the test failure")
)]

use std::fs::{self, File, Permissions};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use entertainarr_core::{Error, Library, LibraryPath};
use tempfile::{Builder, NamedTempFile};

const NOT_A_FILE: &str = "the download's file is not a regular file";
const MISSING_ROOT: &str = "the Library folder is missing";
const INTERRUPTED: &str = "the copy was interrupted";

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

fn copy_blocking(root: &Path, source: &Path, destination: &LibraryPath) -> Result<(), String> {
    // `symlink_metadata`: a symlink is refused, not followed.
    if !fs::symlink_metadata(source)
        .map_err(|e| os_text(&e))?
        .is_file()
    {
        return Err(NOT_A_FILE.to_owned());
    }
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
}
