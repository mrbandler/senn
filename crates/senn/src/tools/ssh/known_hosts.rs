//! The herd's `.known_hosts`: the SSH host keys of its hosts, tracked in Git.
//!
//! Tailnet SSH (probe, secret push, deploy-rs) trusts only this file. A key is recorded on
//! the first connection; a changed key is an error until Senn removes the old one on a
//! reinstall or a destroy. Public SSH to install systems uses no known hosts at all.

use std::ffi::OsString;
use std::path::PathBuf;

use tokio::sync::{RwLock, RwLockReadGuard};

use crate::error::Result;
use crate::event::Step;
use crate::executor::{Command, Executor};

/// The known hosts file of one herd.
#[derive(Debug)]
pub(super) struct KnownHosts {
    /// The path of the file.
    path: PathBuf,

    /// Guards the file. Tailnet ssh calls hold a read guard, because ssh appends a new key to
    /// the file. [`KnownHosts::remove`] holds the write guard, because `ssh-keygen -R` rewrites
    /// the file and would lose a key appended in the meantime.
    lock: RwLock<()>,
}

impl KnownHosts {
    /// The environment variable that carries the path of the file to ssh. ssh expands it in
    /// `UserKnownHostsFile`, so the options hold no path, and a path with a space survives
    /// tools that split the options at spaces (deploy-rs `--ssh-opts`).
    const VARIABLE: &str = "SENN_KNOWN_HOSTS";

    /// The known hosts file at `path`, see [`crate::Layout::known_hosts`].
    #[must_use]
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: RwLock::new(()),
        }
    }

    /// Waits until no [`KnownHosts::remove`] runs and holds the file against one until the
    /// guard drops. Hold it for the whole ssh call: ssh appends a new key after the handshake.
    pub(super) async fn read(&self) -> RwLockReadGuard<'_, ()> {
        self.lock.read().await
    }

    /// The ssh options for tailnet connections of Senn: a new key is recorded, so the call must
    /// hold [`KnownHosts::read`]. They name the file only through [`KnownHosts::VARIABLE`], so
    /// every ssh call needs [`KnownHosts::env`] too.
    ///
    /// Returns the options, each `-o` followed by its value.
    #[must_use]
    pub(super) fn options() -> Vec<String> {
        Self::checked("accept-new")
    }

    /// The ssh options for tools that run ssh themselves and hold no lock (deploy-rs). They
    /// trust only keys already in the file and never write it, so a concurrent
    /// [`KnownHosts::remove`] can't lose a key.
    ///
    /// Returns the options, each `-o` followed by its value.
    #[must_use]
    pub(super) fn read_only_options() -> Vec<String> {
        Self::checked("yes")
    }

    /// The ssh options for tailnet connections.
    ///
    /// - `check`: the value of `StrictHostKeyChecking`.
    ///
    /// Returns the options, each `-o` followed by its value.
    fn checked(check: &str) -> Vec<String> {
        vec![
            "-o".to_owned(),
            // Never prompt; a question fails the connection.
            "BatchMode=yes".to_owned(),
            "-o".to_owned(),
            format!("UserKnownHostsFile=${{{}}}", Self::VARIABLE),
            "-o".to_owned(),
            format!("StrictHostKeyChecking={check}"),
            "-o".to_owned(),
            // Readable host names, so a changed key shows in the diff.
            "HashKnownHosts=no".to_owned(),
        ]
    }

    /// The environment of every tailnet ssh call.
    ///
    /// Returns [`KnownHosts::VARIABLE`] with the path of the file.
    #[must_use]
    pub(super) fn env(&self) -> Vec<(String, String)> {
        vec![(Self::VARIABLE.to_owned(), self.path.display().to_string())]
    }

    /// Removes the key of `host` with `ssh-keygen -R` and deletes the `.old` backup that
    /// ssh-keygen leaves. Does nothing if the file doesn't exist.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`], and [`crate::Error::Io`] if the backup can't be deleted.
    pub(super) async fn remove<E: Executor>(
        &self,
        executor: &E,
        ssh_keygen: &str,
        host: &str,
        step: &Step,
    ) -> Result<()> {
        let _guard = self.lock.write().await;

        if !self.path.exists() {
            return Ok(());
        }

        let file = self.path.display().to_string();
        let command = &Command::new(ssh_keygen)
            .args(["-R", host, "-f", &file])
            .build();

        executor.run(command, step).await?;

        let mut backup = OsString::from(&self.path);
        backup.push(".old");

        match std::fs::remove_file(backup) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::event::step;
    use crate::executor::fake::Fake;

    /// The step the tests run in.
    fn step() -> Step {
        Step::new(step::Kind::Cleanup, Some("cloud-b"))
    }

    #[tokio::test]
    async fn remove_runs_ssh_keygen_and_deletes_its_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".known_hosts");
        std::fs::write(&path, "cloud-b ssh-ed25519 AAAA\n").unwrap();
        let known = KnownHosts::new(path);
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
        let path = dir.path().join(".known_hosts");
        std::fs::write(&path, "").unwrap();
        // ssh-keygen writes no backup if the file has no key of the host.
        let fake = Fake::new(|_| Some(String::new()));

        KnownHosts::new(path)
            .remove(&fake, "ssh-keygen", "cloud-b", &step())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn remove_waits_for_a_running_ssh_call() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".known_hosts");
        std::fs::write(&path, "").unwrap();
        let known = KnownHosts::new(path);
        let fake = Fake::new(|_| Some(String::new()));
        let step = step();

        let guard = known.read().await;
        let mut remove = Box::pin(known.remove(&fake, "ssh-keygen", "cloud-b", &step));
        let waited = tokio::time::timeout(Duration::from_millis(50), &mut remove).await;

        assert!(waited.is_err(), "remove ran during an ssh call");
        assert_eq!(fake.programs(), [] as [String; 0]);

        drop(guard);
        remove.await.unwrap();

        assert_eq!(fake.programs(), ["ssh-keygen"]);
    }

    #[tokio::test]
    async fn remove_without_a_file_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".known_hosts");
        let fake = Fake::new(|_| None);

        KnownHosts::new(path)
            .remove(&fake, "ssh-keygen", "cloud-b", &step())
            .await
            .unwrap();

        assert_eq!(fake.programs(), [] as [String; 0]);
    }
}
