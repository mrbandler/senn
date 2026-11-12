//! The herd's `.known_hosts`: the SSH host keys of its hosts, tracked in Git.
//!
//! Tailnet SSH (probe, secret push, deploy-rs) trusts only this file. A key is recorded on
//! the first connection; a changed key is an error until Senn removes the old one on a
//! reinstall or a destroy. Public SSH to install systems uses no known hosts at all.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use tokio::sync::Mutex;

use crate::error::Result;
use crate::event::Step;
use crate::executor::{Command, Executor};

/// The SSH login of Senn on a host at an address: `root@<address>`.
pub struct Login<'a>(pub &'a str);

impl fmt::Display for Login<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "root@{}", self.0)
    }
}

/// The known hosts file of one herd.
#[derive(Debug)]
pub struct KnownHosts {
    /// The path of the file.
    path: PathBuf,

    /// Serializes [`KnownHosts::remove`]: two `ssh-keygen -R` at once can lose a removal.
    lock: Mutex<()>,
}

impl KnownHosts {
    /// The ssh options for a fresh server, whose host key is not known yet: no known hosts
    /// file, no host key check, and never a prompt. The counterpart of [`KnownHosts::options`].
    pub const NONE: [&str; 3] = [
        "UserKnownHostsFile=/dev/null",
        "StrictHostKeyChecking=no",
        "BatchMode=yes",
    ];

    /// The file `.known_hosts` in the herd repository at `herd`.
    #[must_use]
    pub fn new(herd: &Path) -> Self {
        Self {
            path: herd.join(".known_hosts"),
            lock: Mutex::new(()),
        }
    }

    /// The ssh options for tailnet connections.
    #[must_use]
    pub fn options(&self) -> Vec<String> {
        vec![
            "-o".to_owned(),
            // Never prompt; a question fails the connection.
            "BatchMode=yes".to_owned(),
            "-o".to_owned(),
            format!("UserKnownHostsFile={}", self.path.display()),
            "-o".to_owned(),
            "StrictHostKeyChecking=accept-new".to_owned(),
            "-o".to_owned(),
            // Readable host names, so a changed key shows in the diff.
            "HashKnownHosts=no".to_owned(),
        ]
    }

    /// [`KnownHosts::options`] as one string, for `deploy --ssh-opts`.
    #[must_use]
    pub fn options_line(&self) -> String {
        self.options().join(" ")
    }

    /// Removes the key of `host` with `ssh-keygen -R` and deletes the `.old` backup that
    /// ssh-keygen leaves. Does nothing if the file doesn't exist.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`], and [`crate::Error::Io`] if the backup can't be deleted.
    pub async fn remove<E: Executor>(&self, executor: &E, ssh_keygen: &str, host: &str, step: &Step) -> Result<()> {
        let _guard = self.lock.lock().await;
        if !self.path.exists() {
            return Ok(());
        }
        let file = self.path.display().to_string();
        executor
            .run(
                &Command::new(ssh_keygen)
                    .args(["-R", host, "-f", &file])
                    .build(),
                step,
            )
            .await?;
        let mut backup = OsString::from(&self.path);
        backup.push(".old");
        match std::fs::remove_file(backup) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::event::step;
    use crate::executor::fake::Fake;

    fn step() -> Step {
        Step::new(step::Kind::Cleanup, Some("cloud-b"))
    }

    #[test]
    fn options_point_ssh_at_the_herd_file() {
        let known = KnownHosts::new(Path::new("/herd"));

        assert_eq!(
            known.options(),
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "UserKnownHostsFile=/herd/.known_hosts",
                "-o",
                "StrictHostKeyChecking=accept-new",
                "-o",
                "HashKnownHosts=no",
            ]
        );
        assert_eq!(
            known.options_line(),
            "-o BatchMode=yes -o UserKnownHostsFile=/herd/.known_hosts -o StrictHostKeyChecking=accept-new -o HashKnownHosts=no"
        );
    }

    #[tokio::test]
    async fn remove_runs_ssh_keygen_and_deletes_its_backup() {
        let dir = tempfile::tempdir().unwrap();
        let known = KnownHosts::new(dir.path());
        std::fs::write(dir.path().join(".known_hosts"), "cloud-b ssh-ed25519 AAAA\n").unwrap();
        let backup = dir.path().join(".known_hosts.old");
        let made = backup.clone();
        // ssh-keygen -R writes <file>.old; the fake does the same.
        let fake = Fake::new(move |_| {
            std::fs::write(&made, "").unwrap();
            Some(String::new())
        });

        known
            .remove(&fake, "ssh-keygen", "cloud-b", &step())
            .await
            .unwrap();

        let call = &fake.calls()[0];
        assert_eq!(call.program, "ssh-keygen");
        assert_eq!(
            call.args,
            [
                "-R",
                "cloud-b",
                "-f",
                &dir.path().join(".known_hosts").display().to_string()
            ]
        );
        assert!(!backup.exists());
    }

    #[tokio::test]
    async fn remove_without_a_backup_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".known_hosts"), "").unwrap();
        // ssh-keygen writes no backup if the file has no key of the host.
        let fake = Fake::new(|_| Some(String::new()));

        KnownHosts::new(dir.path())
            .remove(&fake, "ssh-keygen", "cloud-b", &step())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn remove_without_a_file_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::new(|_| None);

        KnownHosts::new(dir.path())
            .remove(&fake, "ssh-keygen", "cloud-b", &step())
            .await
            .unwrap();

        assert_eq!(fake.programs(), [] as [String; 0]);
    }
}
