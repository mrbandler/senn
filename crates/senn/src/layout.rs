//! Where Senn keeps its files in a herd repository.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Where Senn keeps its files in a herd repository.
#[derive(Debug, Clone)]
pub struct Layout {
    /// The herd repository, the root of its flake.
    herd: PathBuf,
}

impl Layout {
    /// The name of the core root, the tofu root of the hosts.
    pub const CORE: &str = "core";

    /// The name of the Senn state directory in the herd repository. Git ignores it.
    const STATE: &str = ".senn";

    /// The name of the log directory in the state directory.
    const LOGS: &str = "logs";

    /// The name of the flake file that every herd repository has at its root.
    const FLAKE: &str = "flake.nix";

    /// The name of the known hosts file in the herd repository. Git tracks it.
    const KNOWN_HOSTS: &str = ".known_hosts";

    /// The layout of the herd repository at `herd`.
    #[must_use]
    pub fn new(herd: &Path) -> Self {
        Self { herd: herd.to_owned() }
    }

    /// Checks that the herd path has a `flake.nix`. Nothing is created before this check, so a
    /// path without a flake leaves no files behind. Only Nix knows whether the flake is a herd
    /// (it has the `senn-manifest` output); the Evaluate step finds that out.
    ///
    /// # Errors
    ///
    /// [`Error::NoFlake`] if `<herd>/flake.nix` does not exist.
    pub fn check(&self) -> Result<()> {
        let flake = self.herd.join(Self::FLAKE);

        if flake.is_file() {
            Ok(())
        } else {
            Err(Error::NoFlake(self.herd.clone()))
        }
    }

    /// The herd repository, the root of its flake.
    #[must_use]
    pub fn herd(&self) -> &Path {
        &self.herd
    }

    /// The Senn state directory, `<herd>/.senn`. Git ignores it.
    #[must_use]
    pub fn state(&self) -> PathBuf {
        self.herd.join(Self::STATE)
    }

    /// The tofu root `name`, such as [`Layout::CORE`], in `<herd>/.senn/<name>`.
    #[must_use]
    pub fn root(&self, name: &str) -> PathBuf {
        self.state().join(name)
    }

    /// The log directory, `<herd>/.senn/logs`.
    #[must_use]
    pub fn logs(&self) -> PathBuf {
        self.state().join(Self::LOGS)
    }

    /// The known hosts file, `<herd>/.known_hosts`.
    #[must_use]
    pub fn known_hosts(&self) -> PathBuf {
        self.herd.join(Self::KNOWN_HOSTS)
    }

    /// The flake output of the NixOS configuration of `host`, for tools that build or
    /// deploy it (nixos-anywhere `--flake`, deploy-rs).
    ///
    /// - `host`: the host name.
    ///
    /// Returns `<herd>#<host>`.
    #[must_use]
    pub fn flake(&self, host: &str) -> String {
        format!("{}#{host}", self.herd.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paths_are_in_the_herd() {
        let layout = Layout::new(Path::new("/herd"));

        assert_eq!(layout.herd(), Path::new("/herd"));
        assert_eq!(layout.state(), Path::new("/herd/.senn"));
        assert_eq!(layout.root(Layout::CORE), Path::new("/herd/.senn/core"));
        assert_eq!(layout.logs(), Path::new("/herd/.senn/logs"));
        assert_eq!(layout.known_hosts(), Path::new("/herd/.known_hosts"));
        assert_eq!(layout.flake("cloud-a"), "/herd#cloud-a");
    }

    #[test]
    fn a_directory_without_a_flake_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());

        assert!(matches!(layout.check(), Err(Error::NoFlake(_))));

        std::fs::write(dir.path().join("flake.nix"), "{}").unwrap();
        assert!(layout.check().is_ok());
    }
}
