//! The private temporary directory of one install and the files in it.

use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The files of one install in a private temporary directory, deleted on drop.
pub(super) struct Prepared {
    /// The directory that holds the files.
    pub(super) dir: tempfile::TempDir,
}

impl Prepared {
    /// The file name of the install key.
    const KEY: &str = "install-key";

    /// The directory name of the tree nixos-anywhere copies to the host.
    const EXTRA: &str = "extra";

    /// The mode of each file: only the owner can read and write it.
    const FILE_MODE: u32 = 0o600;

    /// The mode of each directory: only the owner can enter it.
    const DIR_MODE: u32 = 0o700;

    /// The install key.
    pub(super) fn key(&self) -> PathBuf {
        self.dir.path().join(Self::KEY)
    }

    /// The tree nixos-anywhere copies to the host.
    pub(super) fn extra(&self) -> PathBuf {
        self.dir.path().join(Self::EXTRA)
    }

    /// Creates a new file only the owner can read (mode 0600).
    pub(super) fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(Self::FILE_MODE)
            .open(path)?
            .write_all(contents.as_bytes())
    }

    /// Creates `dir` and its parents; `dir` itself gets mode 0700.
    pub(super) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, Permissions::from_mode(Self::DIR_MODE))
    }
}
