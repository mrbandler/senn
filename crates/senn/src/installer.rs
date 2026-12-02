//! First install of a host with nixos-anywhere.
//!
//! Runs outside of OpenTofu, so no secret ever enters the tofu state. The install key and
//! the host secrets exist only in a private temporary directory during the install.

use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::event::Step;
use crate::known_hosts::KnownHosts;
use crate::manifest::Manifest;
use crate::runner::{Cmd, Runner};
use crate::secrets::Secrets;

/// The files of one install in a private temporary directory, deleted on drop.
pub struct Prepared {
    dir: tempfile::TempDir,
}

impl Prepared {
    /// The install key.
    fn key(&self) -> PathBuf {
        self.dir.path().join("install-key")
    }

    /// The tree nixos-anywhere copies to the host.
    fn extra(&self) -> PathBuf {
        self.dir.path().join("extra")
    }
}

/// Installs hosts of one herd.
pub struct Installer<'a, R: Runner> {
    runner: &'a R,

    manifest: &'a Manifest,

    secrets: &'a Secrets<'a, R>,

    /// The herd flake, the source of each host's NixOS configuration.
    herd: &'a Path,

    known_hosts: &'a KnownHosts,
}

impl<'a, R: Runner> Installer<'a, R> {
    /// An installer for the hosts of the herd flake at `herd`.
    #[must_use]
    pub const fn new(
        runner: &'a R,
        manifest: &'a Manifest,
        secrets: &'a Secrets<'a, R>,
        herd: &'a Path,
        known_hosts: &'a KnownHosts,
    ) -> Self {
        Self {
            runner,
            manifest,
            secrets,
            herd,
            known_hosts,
        }
    }

    /// Checks whether `host` is installed: root SSH to it over the tailnet works.
    ///
    /// A fresh machine is not on the tailnet yet. An installed host doesn't accept the
    /// install key. So a wrong "not installed" can't lead to wiping a running host.
    ///
    /// # Errors
    ///
    /// The errors of [`Runner::exec`] if `ssh` can't start. A failed connection is `false`.
    pub async fn is_installed(&self, host: &str, step: &Step) -> Result<bool> {
        let cmd = Cmd::new(&self.manifest.tools.ssh)
            .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5"])
            .args(self.known_hosts.ssh_options())
            .args([format!("root@{host}"), "true".to_owned()]);

        Ok(self.runner.exec(&cmd, step).await?.code == Some(0))
    }

    /// Waits until `host` answers over the tailnet, probing every `interval` for at most
    /// `timeout`. A fresh install needs this: the host reboots and joins the tailnet on its own.
    ///
    /// # Errors
    ///
    /// The errors of [`Installer::is_installed`], and [`Error::NotOnTailnet`] after `timeout`.
    pub async fn wait_until_installed(
        &self,
        host: &str,
        timeout: Duration,
        interval: Duration,
        step: &Step,
    ) -> Result<()> {
        let start = Instant::now();
        loop {
            if self.is_installed(host, step).await? {
                return Ok(());
            }
            if start.elapsed() >= timeout {
                return Err(Error::NotOnTailnet(host.to_owned()));
            }
            tokio::time::sleep(interval).await;
        }
    }

    /// Writes the install key and the secrets of `host` to a private temporary directory
    /// (mode 0700, files 0600). The secrets go to `/var/lib/senn/secrets` on the host.
    ///
    /// # Errors
    ///
    /// The errors of [`Secrets::read`], [`Error::UnknownHost`] and [`Error::Io`].
    pub async fn prepare(&self, host: &str, step: &Step) -> Result<Prepared> {
        let prepared = Prepared {
            dir: tempfile::tempdir()?,
        };
        let mut private = self.secrets.read(&self.manifest.install_key, step).await?;
        if !private.ends_with('\n') {
            // OpenSSH rejects a private key without a final newline.
            private.push('\n');
        }
        Self::write_private(&prepared.key(), &private)?;
        let dir = prepared.extra().join("var/lib/senn/secrets");
        Self::create_private_dir(&dir)?;
        for (name, reference) in &self.manifest.host(host)?.secrets {
            let value = self.secrets.read(reference, step).await?;
            Self::write_private(&dir.join(name.as_str()), &value)?;
        }

        Ok(prepared)
    }

    /// Waits until `ipv4` accepts the install key. Only a fresh image or the rescue system
    /// does: an installed host refuses it and has no public SSH. So success proves that the
    /// disk of `host` will be wiped, and Senn may remove what the old install left behind.
    ///
    /// # Errors
    ///
    /// The errors of [`Runner::exec`] if `ssh` can't start, and
    /// [`Error::InstallKeyRefused`] if the key is still refused after `timeout`.
    pub async fn wait_for_install_key(
        &self,
        host: &str,
        prepared: &Prepared,
        ipv4: &str,
        timeout: Duration,
        interval: Duration,
        step: &Step,
    ) -> Result<()> {
        let key = prepared.key().display().to_string();
        let target = format!("root@{ipv4}");
        let cmd = Cmd::new(&self.manifest.tools.ssh).args([
            "-i",
            &key,
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "IdentityAgent=none",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "UserKnownHostsFile=/dev/null",
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "LogLevel=ERROR",
            &target,
            "true",
        ]);
        let start = Instant::now();
        loop {
            // A fresh server needs a moment before sshd answers.
            if self.runner.exec(&cmd, step).await?.code == Some(0) {
                return Ok(());
            }
            if start.elapsed() >= timeout {
                return Err(Error::InstallKeyRefused(host.to_owned()));
            }
            tokio::time::sleep(interval).await;
        }
    }

    /// Installs NixOS on `host` at `ipv4` with nixos-anywhere, with the files of `prepared`.
    ///
    /// # Errors
    ///
    /// The errors of [`Runner::run`] if nixos-anywhere fails.
    pub async fn run(&self, host: &str, prepared: &Prepared, ipv4: &str, step: &Step) -> Result<()> {
        self.runner
            .run(
                &Cmd::new(&self.manifest.tools.nixos_anywhere).args([
                    "--flake".to_owned(),
                    format!("{}#{host}", self.herd.display()),
                    "--target-host".to_owned(),
                    format!("root@{ipv4}"),
                    "-i".to_owned(),
                    prepared.key().display().to_string(),
                    "--extra-files".to_owned(),
                    prepared.extra().display().to_string(),
                    "--build-on".to_owned(),
                    "remote".to_owned(),
                    "--ssh-option".to_owned(),
                    "UserKnownHostsFile=/dev/null".to_owned(),
                    "--ssh-option".to_owned(),
                    "StrictHostKeyChecking=no".to_owned(),
                ]),
                step,
            )
            .await
            .map(drop)
    }

    /// Creates a new file only the owner can read (mode 0600).
    fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?
            .write_all(contents.as_bytes())
    }

    /// Creates `dir` and its parents; `dir` itself gets mode 0700.
    fn create_private_dir(dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, Permissions::from_mode(0o700))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Stage;
    use crate::known_hosts::KnownHosts;
    use crate::manifest::tests::SAMPLE;
    use crate::runner::fake::Fake;

    fn step() -> Step {
        Step::new(0, Stage::Install, Some("cloud-a"))
    }

    /// The permission bits of `path`.
    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn installed_means_reachable_over_the_tailnet() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let known = KnownHosts::new(Path::new("/herd"));

        let up = Fake::new(|_| Some(String::new()));
        let secrets = Secrets::new(&up, "backend");
        assert!(
            Installer::new(&up, &m, &secrets, Path::new("/herd"), &known)
                .is_installed("cloud-a", &step())
                .await
                .unwrap()
        );
        assert_eq!(up.calls()[0].args.last().unwrap(), "true");
        assert!(up.calls()[0].args.contains(&"root@cloud-a".to_owned()));
        assert!(
            up.calls()[0]
                .args
                .contains(&"UserKnownHostsFile=/herd/.known_hosts".to_owned())
        );

        let down = Fake::new(|_| None);
        let secrets = Secrets::new(&down, "backend");
        assert!(
            !Installer::new(&down, &m, &secrets, Path::new("/herd"), &known)
                .is_installed("cloud-a", &step())
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn waits_until_the_host_answers_over_the_tailnet() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let known = KnownHosts::new(Path::new("/herd"));
        let probes = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = probes.clone();
        // The third probe succeeds.
        let fake = Fake::new(move |_| {
            counted.set(counted.get() + 1);
            (counted.get() >= 3).then(String::new)
        });
        let secrets = Secrets::new(&fake, "backend");
        let installer = Installer::new(&fake, &m, &secrets, Path::new("/herd"), &known);

        installer
            .wait_until_installed("cloud-a", Duration::from_secs(60), Duration::ZERO, &step())
            .await
            .unwrap();

        assert_eq!(probes.get(), 3);
    }

    #[tokio::test]
    async fn gives_up_when_the_host_never_answers() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let known = KnownHosts::new(Path::new("/herd"));
        let fake = Fake::new(|_| None);
        let secrets = Secrets::new(&fake, "backend");
        let installer = Installer::new(&fake, &m, &secrets, Path::new("/herd"), &known);

        let result = installer
            .wait_until_installed("cloud-a", Duration::ZERO, Duration::ZERO, &step())
            .await;

        assert!(
            matches!(result, Err(Error::NotOnTailnet(ref h)) if h == "cloud-a"),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn install_runs_nixos_anywhere_with_key_and_host_secrets() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let known = KnownHosts::new(Path::new("/herd"));
        let seen = std::rc::Rc::new(std::cell::RefCell::new(None::<PathBuf>));
        let seen_in_fake = seen.clone();
        // Check the files while nixos-anywhere "runs": they are deleted afterwards.
        let fake = Fake::new(move |cmd| match cmd.program.as_str() {
            "backend" => {
                let req: serde_json::Value = serde_json::from_str(cmd.stdin.as_deref().unwrap()).unwrap();
                let value = format!("value-of-{}", req["ref"].as_str().unwrap());
                Some(serde_json::json!({ "value": value }).to_string())
            },
            "nixos-anywhere" => {
                let arg = |flag: &str| {
                    let i = cmd.args.iter().position(|a| a == flag).unwrap();
                    PathBuf::from(&cmd.args[i + 1])
                };
                let key = arg("-i");
                assert_eq!(std::fs::read_to_string(&key).unwrap(), "value-of-op://v/install/key\n");
                let dir = arg("--extra-files").join("var/lib/senn/secrets");
                let secret = dir.join("tailscale-authkey");
                assert_eq!(std::fs::read_to_string(&secret).unwrap(), "value-of-op://v/ts/key");
                assert_eq!(mode(&key), 0o600);
                assert_eq!(mode(&secret), 0o600);
                assert_eq!(mode(&dir), 0o700);
                *seen_in_fake.borrow_mut() = Some(key);
                Some(String::new())
            },
            _ => None,
        });
        let secrets = Secrets::new(&fake, "backend");

        let installer = Installer::new(&fake, &m, &secrets, Path::new("/herd"), &known);
        let prepared = installer.prepare("cloud-a", &step()).await.unwrap();
        installer
            .run("cloud-a", &prepared, "1.2.3.4", &step())
            .await
            .unwrap();
        drop(prepared);

        let call = fake
            .calls()
            .into_iter()
            .find(|c| c.program == "nixos-anywhere")
            .unwrap();
        assert_eq!(
            &call.args[..4],
            ["--flake", "/herd#cloud-a", "--target-host", "root@1.2.3.4"]
        );
        assert!(call.args.windows(2).any(|w| w == ["--build-on", "remote"]));
        for option in ["UserKnownHostsFile=/dev/null", "StrictHostKeyChecking=no"] {
            assert!(
                call.args.windows(2).any(|w| w == ["--ssh-option", option]),
                "{option} missing: {:?}",
                call.args
            );
        }
        let key = seen.borrow().clone().unwrap();
        assert!(!key.exists(), "install key still on disk");
    }

    #[tokio::test]
    async fn the_install_key_check_uses_only_the_key_and_no_known_hosts() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let known = KnownHosts::new(Path::new("/herd"));
        let fake = Fake::new(|cmd| match cmd.program.as_str() {
            "backend" => Some(r#"{"value":"key"}"#.to_owned()),
            _ => Some(String::new()),
        });
        let secrets = Secrets::new(&fake, "backend");
        let installer = Installer::new(&fake, &m, &secrets, Path::new("/herd"), &known);

        let prepared = installer.prepare("cloud-a", &step()).await.unwrap();
        installer
            .wait_for_install_key("cloud-a", &prepared, "1.2.3.4", Duration::ZERO, Duration::ZERO, &step())
            .await
            .unwrap();

        let ssh = fake
            .calls()
            .into_iter()
            .find(|c| c.program == "ssh")
            .unwrap();
        for option in [
            "IdentitiesOnly=yes",
            "IdentityAgent=none",
            "UserKnownHostsFile=/dev/null",
            "BatchMode=yes",
        ] {
            assert!(
                ssh.args.contains(&option.to_owned()),
                "{option} missing: {:?}",
                ssh.args
            );
        }
        assert!(ssh.args.contains(&"root@1.2.3.4".to_owned()));
    }

    #[tokio::test]
    async fn a_refused_install_key_stops_before_the_install() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let known = KnownHosts::new(Path::new("/herd"));
        let fake = Fake::new(|cmd| (cmd.program == "backend").then(|| r#"{"value":"key"}"#.to_owned()));
        let secrets = Secrets::new(&fake, "backend");
        let installer = Installer::new(&fake, &m, &secrets, Path::new("/herd"), &known);

        let prepared = installer.prepare("cloud-a", &step()).await.unwrap();
        let result = installer
            .wait_for_install_key("cloud-a", &prepared, "1.2.3.4", Duration::ZERO, Duration::ZERO, &step())
            .await;

        assert!(
            matches!(result, Err(Error::InstallKeyRefused(ref h)) if h == "cloud-a"),
            "{result:?}"
        );
        assert!(!fake.programs().contains(&"nixos-anywhere".to_owned()));
    }
}
