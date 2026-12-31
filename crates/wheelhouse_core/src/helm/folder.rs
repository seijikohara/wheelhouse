//! Identifies the content of a folder with a chart.
//!
//! The version of a chart in a folder can stay the same after a change of its files. Helm
//! reads the folder for the review and again for the upgrade.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read as _},
    os::unix::ffi::OsStrExt as _,
    path::Path,
};

use sha2::{Digest as _, Sha256};

use crate::Error;

/// The limits of a chart. A larger folder contains other files, such as a home folder, and
/// the app would read it for a long time.
const LIMITS: Limits = Limits {
    entries: 10_000,
    mebibytes: 100,
};
/// The data of Git at the top of the folder. A Git command, such as `git fetch`, changes
/// the data without a change of the chart.
const GIT_DATA: &str = ".git";
/// The file in which the Finder keeps the view of a folder.
const FINDER_DATA: &str = ".DS_Store";
/// The number of bytes that the app reads at once.
const PART: usize = 64 * 1024;

struct Limits {
    /// The number of files and folders. The number also ends a circle of links.
    entries: usize,
    /// The size of all files together.
    mebibytes: u64,
}

/// Returns a digest of the relative paths and the content of the files in a folder. The
/// path can also lead to a packaged chart. The digest contains no [`GIT_DATA`] and no
/// [`FINDER_DATA`].
pub(super) async fn digest(folder: &Path) -> Result<[u8; 32], Error> {
    let folder = folder.to_owned();
    // The work of a canceled review ends at the limits.
    let work = tokio::task::spawn_blocking(move || read(&folder, &LIMITS));
    work.await.map_err(io::Error::other)?
}

fn read(folder: &Path, limits: &Limits) -> Result<[u8; 32], Error> {
    let unreadable = |path: &Path, error: io::Error| {
        Error::NotPossible(format!(
            "The file {} cannot be read: {error}",
            path.display()
        ))
    };
    let too_large = |limit: String| {
        Error::NotPossible(format!(
            "The folder {} contains more than {limit}. Move the files that are not a part of \
             the chart to another folder",
            folder.display()
        ))
    };
    let (mut files, mut count) = (Vec::new(), 1);
    let mut left = vec![folder.to_owned()];
    while let Some(path) = left.pop() {
        // Helm follows links too.
        let kind = fs::metadata(&path).map_err(|error| unreadable(&path, error))?;
        if kind.is_file() {
            if path.file_name() != Some(OsStr::new(FINDER_DATA)) {
                files.push(path);
            }
        } else if kind.is_dir() {
            for entry in fs::read_dir(&path).map_err(|error| unreadable(&path, error))? {
                let entry = entry.map_err(|error| unreadable(&path, error))?;
                if path == folder && entry.file_name() == GIT_DATA {
                    continue;
                }
                count += 1;
                if count > limits.entries {
                    return Err(too_large(format!("{} files and folders", limits.entries)));
                }
                left.push(entry.path());
            }
        } else {
            // A read of a pipe could wait forever.
            return Err(Error::NotPossible(format!(
                "{} is not a file and not a folder, so it cannot be a part of a chart",
                path.display()
            )));
        }
    }
    files.sort();
    let (mut all, mut size) = (Sha256::new(), 0);
    let mut part = vec![0; PART];
    for path in files {
        let mut file = File::open(&path).map_err(|error| unreadable(&path, error))?;
        let mut content = Sha256::new();
        loop {
            let length = file.read(&mut part);
            let length = length.map_err(|error| unreadable(&path, error))?;
            if length == 0 {
                break;
            }
            size += length as u64;
            if size > limits.mebibytes << 20 {
                return Err(too_large(format!("{} MiB", limits.mebibytes)));
            }
            content.update(&part[..length]);
        }
        let name = path.strip_prefix(folder).unwrap_or(&path);
        let name = name.as_os_str().as_bytes();
        // The length separates the name from the content.
        all.update((name.len() as u64).to_le_bytes());
        all.update(name);
        all.update(content.finalize());
    }
    Ok(all.finalize().into())
}

#[cfg(test)]
mod tests {
    use std::os::unix::{fs::symlink, net::UnixListener};

    use super::*;

    #[test]
    fn each_change_of_a_file_changes_the_digest() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let digest = || read(folder.path(), &LIMITS).unwrap();
        fs::create_dir(path("templates")).unwrap();
        fs::write(path("templates/a"), "bc").unwrap();
        fs::write(path("Chart.yaml"), "name: web").unwrap();
        let mut digests = vec![digest()];
        assert_eq!(digest(), digests[0]);
        fs::write(path("templates/a"), "cb").unwrap();
        digests.push(digest());
        // The names and the content together have the same letters.
        fs::remove_file(path("templates/a")).unwrap();
        fs::write(path("templates/ac"), "b").unwrap();
        digests.push(digest());
        fs::write(path("templates/empty"), "").unwrap();
        digests.push(digest());
        // Helm reads the file behind a link.
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("b"), "1").unwrap();
        symlink(other.path(), path("charts")).unwrap();
        digests.push(digest());
        fs::write(other.path().join("b"), "2").unwrap();
        digests.push(digest());
        let count = digests.len();
        digests.sort_unstable();
        digests.dedup();
        assert_eq!(digests.len(), count);

        // The path can lead to a packaged chart.
        let package = path("Chart.yaml");
        let before = read(&package, &LIMITS).unwrap();
        fs::write(&package, "name: api").unwrap();
        assert_ne!(read(&package, &LIMITS).unwrap(), before);
    }

    #[test]
    fn git_and_the_finder_do_not_change_the_digest() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let digest = || read(folder.path(), &LIMITS).unwrap();
        fs::create_dir_all(path("charts/web")).unwrap();
        fs::write(path("Chart.yaml"), "name: web").unwrap();
        let first = digest();
        fs::create_dir(path(".git")).unwrap();
        fs::write(path(".git/index"), "1").unwrap();
        // The socket of the file system monitor of Git is not a file and not a folder.
        let _monitor = UnixListener::bind(path(".git/monitor")).unwrap();
        fs::write(path(".DS_Store"), "1").unwrap();
        fs::write(path("charts/web/.DS_Store"), "1").unwrap();
        assert_eq!(digest(), first);
        // The folder of a worktree or a submodule contains a file with the name.
        fs::remove_dir_all(path(".git")).unwrap();
        fs::write(path(".git"), "gitdir: ../git").unwrap();
        assert_eq!(digest(), first);

        // The other files stay in the comparison.
        fs::write(path(".gitignore"), "1").unwrap();
        let mut digests = vec![first, digest()];
        fs::write(path("charts/web/.git"), "1").unwrap();
        digests.push(digest());
        fs::create_dir(path("templates")).unwrap();
        fs::create_dir(path("templates/.DS_Store")).unwrap();
        fs::write(path("templates/.DS_Store/a"), "1").unwrap();
        digests.push(digest());
        let count = digests.len();
        digests.sort_unstable();
        digests.dedup();
        assert_eq!(digests.len(), count);
    }

    #[test]
    fn a_folder_without_a_limit_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let limits = Limits {
            entries: 4,
            mebibytes: 1,
        };
        let problem = |path: &Path| read(path, &limits).unwrap_err().to_string();
        fs::write(path("a"), vec![0; 1 << 20]).unwrap();
        fs::write(path("b"), "").unwrap();
        assert!(read(folder.path(), &limits).is_ok());
        fs::write(path("b"), "1").unwrap();
        let text = problem(folder.path());
        assert!(text.contains("more than 1 MiB"), "{text}");
        // A link to the folder itself has no end.
        fs::write(path("b"), "").unwrap();
        symlink(folder.path(), path("c")).unwrap();
        let text = problem(folder.path());
        assert!(text.contains("more than 4 files and folders"), "{text}");
        let text = problem(&path("missing"));
        assert!(text.contains("missing cannot be read"), "{text}");
        let text = problem(Path::new("/dev/null"));
        assert!(text.contains("not a file"), "{text}");
    }
}
