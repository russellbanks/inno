use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, File},
    io::{self, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use anstream::eprintln;
use anyhow::Context;
use indicatif::{ProgressBar, ProgressStyle};
use inno::{
    Inno,
    path::{ByName, PathError, RelativePath},
};
use regex::Regex;

/// Extracts the installer's files into `destination`, or only those whose extracted path, such as
/// `app/bin/foo.dll`, matches `filter` if one is given. Each constant in a destination becomes a
/// directory of its own, so files installed to `{app}` and `{sys}` cannot collide.
///
/// Each file is streamed to disk rather than held in memory, and is written under a temporary
/// name first, so a file that fails its checksum is not left behind half-written.
///
/// # Errors
///
/// Returns an error if a file cannot be read from the installer, fails its checksum, or cannot be
/// written.
pub fn run<R: Read + Seek>(
    inno: &mut Inno<R>,
    destination: &Path,
    filter: Option<&Regex>,
) -> anyhow::Result<()> {
    fs::create_dir_all(destination)
        .with_context(|| format!("creating {}", destination.display()))?;

    // The filter matches the path the file is extracted to, such as `app/bin/foo.dll`.
    let mut files = inno.streaming_files(|entry| {
        filter.is_none_or(|pattern| {
            entry
                .file()
                .destination()
                .and_then(|file_destination| file_destination.to_relative_path(ByName).ok())
                .is_some_and(|path| pattern.is_match(&path.to_string()))
        })
    });

    let progress = ProgressBar::new(files.len() as u64)
        .with_style(
            ProgressStyle::default_bar()
                .template("{spinner:.cyan} [{bar:40.green/black}] {pos}/{len} {msg}")?
                .progress_chars("───"),
        )
        .with_message(format!("Extracting files to {}", destination.display()));

    let mut lossy_paths = LossyPaths::default();

    while let Some(file) = files.next() {
        let (entry, mut reader) = file?;

        if let Some(relative_path) = output_path(entry.file(), &progress) {
            let claimed = lossy_paths.claim(relative_path.as_path());
            let path = destination.join(&claimed);
            if claimed != relative_path.as_path() {
                // Unlike `ProgressBar::println`, this prints even when stderr is not a terminal
                progress.suspend(|| {
                    eprintln!(
                        "Warning: extracting {relative_path} to {}, because another file was \
                         already extracted there",
                        path.display()
                    );
                });
            }
            progress.set_message(relative_path.to_string());
            write_file(&path, &mut reader, entry.file_location().file_time().into())
                .with_context(|| format!("extracting {}", path.display()))?;
        }

        progress.inc(1);
    }

    progress.finish();
    Ok(())
}

/// Returns where a file is extracted to, relative to the output directory, or `None` to skip it.
/// A file whose destination is not a safe relative path is skipped with a message saying why.
fn output_path(file: &inno::entry::File, progress: &ProgressBar) -> Option<RelativePath> {
    let file_destination = file.destination()?;
    match file_destination.to_relative_path(ByName) {
        Ok(relative_path) => Some(relative_path),
        Err(PathError::Empty) => None,
        Err(error) => {
            // Unlike `ProgressBar::println`, this prints even when stderr is not a terminal
            progress.suspend(|| eprintln!("Warning: skipping {file_destination}: {error}"));
            None
        }
    }
}

/// The paths containing U+FFFD that files have been extracted to, so that no two files share one.
///
/// Each sequence that is malformed in the installer's codepage decodes to U+FFFD, so files with
/// different names in the installer can have the same path here.
///
/// The keys are in lowercase, as Windows ignores case in paths. Each value is how many files have
/// asked for that path.
#[derive(Default)]
struct LossyPaths(HashMap<String, usize>);

impl LossyPaths {
    /// Returns the path to extract a file to, given the `path` it asks for.
    ///
    /// This is `path` itself unless it contains U+FFFD and is taken, in which case its file name
    /// is numbered, such as `foo (2).txt`.
    fn claim(&mut self, path: &Path) -> PathBuf {
        let key = |path: &Path| path.to_string_lossy().to_lowercase();

        if !path.to_string_lossy().contains(char::REPLACEMENT_CHARACTER) {
            return path.to_path_buf();
        }

        let mut claimed = path.to_path_buf();
        // Starting from the last number used keeps this fast when many files ask for one path
        let mut count = self.0.get(&key(path)).copied().unwrap_or(0) + 1;
        if count > 1 {
            claimed = numbered_path(path, count);
            while self.0.contains_key(&key(&claimed)) {
                count += 1;
                claimed = numbered_path(path, count);
            }
        }

        self.0.insert(key(&claimed), 1);
        self.0.insert(key(path), count);
        claimed
    }
}

/// Returns `path` with ` (number)` after its file stem.
fn numbered_path(path: &Path, number: usize) -> PathBuf {
    let mut name = path.file_stem().map(OsString::from).unwrap_or_default();
    name.push(format!(" ({number})"));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    path.with_file_name(name)
}

/// Streams `reader` into the file at `path`, creating its directory if needed, and sets its
/// modified time.
///
/// The data is written to a `.part` file next to `path` and renamed into place only once it has
/// all been read, so an error partway through, such as a checksum mismatch, leaves no file at
/// `path`. The `.part` file is removed on error.
fn write_file(path: &Path, reader: &mut impl Read, modified: SystemTime) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let part = part_path(path);
    let written = File::create(&part).and_then(|file| {
        let mut writer = BufWriter::new(file);
        io::copy(reader, &mut writer)?;
        writer.flush()?;
        let file = writer
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?;
        file.set_modified(modified)
    });

    match written {
        Ok(()) => fs::rename(&part, path),
        Err(error) => {
            let _ = fs::remove_file(&part);
            Err(error)
        }
    }
}

/// Returns `path` with `.part` appended to its file name.
fn part_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(".part");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::{self, Read},
        path::{Path, PathBuf},
        time::{Duration, SystemTime},
    };

    use super::{LossyPaths, part_path, write_file};

    /// A fresh, empty directory for one test.
    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("innex-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Reads `data`, then fails, as a file that fails its checksum does.
    struct FailingReader<'a> {
        data: &'a [u8],
    }

    impl Read for FailingReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.data.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "checksum mismatch",
                ));
            }
            let read = self.data.read(buf)?;
            Ok(read)
        }
    }

    fn files_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn writes_file_and_sets_modified_time() {
        let dir = test_dir("write");
        let path = dir.join("sub").join("file.txt");
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        write_file(&path, &mut &b"hello"[..], modified).unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"hello");
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert_eq!(files_in(&dir.join("sub")), ["file.txt"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_read_leaves_nothing_behind() {
        let dir = test_dir("fail");
        let path = dir.join("file.txt");

        let error = write_file(
            &path,
            &mut FailingReader { data: b"partial" },
            SystemTime::now(),
        )
        .unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(files_in(&dir).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn replaces_an_existing_file() {
        let dir = test_dir("replace");
        let path = dir.join("file.txt");
        fs::write(&path, b"old contents").unwrap();

        write_file(&path, &mut &b"new"[..], SystemTime::now()).unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        fs::remove_dir_all(dir).unwrap();
    }

    /// Claims each of `paths` in turn, and returns where each file is extracted to.
    fn claim_all<const N: usize>(paths: [&str; N]) -> [PathBuf; N] {
        let mut lossy_paths = LossyPaths::default();
        paths.map(|path| lossy_paths.claim(Path::new(path)))
    }

    #[test]
    fn lossy_paths_that_are_the_same_are_numbered() {
        assert_eq!(
            claim_all(["app/\u{FFFD}.txt", "app/\u{FFFD}.txt", "app/\u{FFFD}.txt"]),
            [
                "app/\u{FFFD}.txt",
                "app/\u{FFFD} (2).txt",
                "app/\u{FFFD} (3).txt"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn lossy_paths_without_an_extension_are_numbered() {
        assert_eq!(
            claim_all(["\u{FFFD}/readme", "\u{FFFD}/readme"]),
            ["\u{FFFD}/readme", "\u{FFFD}/readme (2)"].map(PathBuf::from)
        );
    }

    #[test]
    fn numbered_lossy_paths_avoid_other_files() {
        // Whichever comes first, the numbered path or a file that really has that name
        assert_eq!(
            claim_all(["\u{FFFD} (2).txt", "\u{FFFD}.txt", "\u{FFFD}.txt"]),
            ["\u{FFFD} (2).txt", "\u{FFFD}.txt", "\u{FFFD} (3).txt"].map(PathBuf::from)
        );
        assert_eq!(
            claim_all(["\u{FFFD}.txt", "\u{FFFD}.txt", "\u{FFFD} (2).txt"]),
            ["\u{FFFD}.txt", "\u{FFFD} (2).txt", "\u{FFFD} (2) (2).txt"].map(PathBuf::from)
        );
    }

    #[test]
    fn lossy_paths_that_differ_only_in_case_are_numbered() {
        // Windows would open the same file for both
        assert_eq!(
            claim_all(["\u{FFFD}/A.txt", "\u{FFFD}/a.TXT"]),
            ["\u{FFFD}/A.txt", "\u{FFFD}/a (2).TXT"].map(PathBuf::from)
        );
    }

    #[test]
    fn paths_that_are_not_lossy_are_not_numbered() {
        // An installer can list a file twice, such as once per architecture, and the last one wins
        assert_eq!(
            claim_all(["app/foo.dll", "app/foo.dll"]),
            ["app/foo.dll", "app/foo.dll"].map(PathBuf::from)
        );
    }

    #[test]
    fn part_path_appends_to_file_name() {
        assert_eq!(
            part_path(Path::new("out/app/foo.dll")),
            Path::new("out/app/foo.dll.part")
        );
    }
}
