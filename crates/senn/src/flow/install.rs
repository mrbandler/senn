//! First install of a host with nixos-anywhere.
//!
//! Runs outside of OpenTofu, so no secret ever enters the tofu state. The install key and
//! the host secrets exist only in a private temporary directory during the install.

use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::error::{Error, Result};
use crate::event::{Sink, Step, step};
use crate::executor::{Command, Executor};
use crate::flow::cleanup::Cleanup;
use crate::flow::context::Context;
use crate::tools::tofu::Addresses;

/// The SSH option that bounds how long one connection attempt may take.
const CONNECT_TIMEOUT: &str = "ConnectTimeout=5";

/// The files of one install in a private temporary directory, deleted on drop.
struct Prepared {
    /// The directory that holds the files.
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
pub struct Install<'a, E: Executor, S: Sink> {
    /// The shared state of the herd.
    context: &'a Context<'a, E, S>,
}

impl<'a, E: Executor, S: Sink> Install<'a, E, S> {
    /// The Install job for the hosts of the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E, S>) -> Self {
        Self { context }
    }

    /// Installs `host` at `addr` if it is not on the tailnet, as its Install step. Returns
    /// whether it did. Once the server accepts the install key, what an old install of `host`
    /// left behind is removed first.
    ///
    /// # Errors
    ///
    /// The errors of [`Install::is_installed`], [`Context::tailnet`] and [`Cleanup::remove`],
    /// the errors of [`crate::tools::secrets::Secrets::read`], [`Error::UnknownHost`] and
    /// [`Error::Io`] while the install files are written, [`Error::InstallKeyRefused`] if the
    /// key is still refused after the timeout, and the errors of [`Executor::run`] if ssh can't
    /// start or nixos-anywhere fails.
    pub async fn run(&self, host: &str, addr: &Addresses) -> Result<bool> {
        self.context
            .sink
            .summarized(
                Step::new(step::Kind::Install, Some(host)),
                async |s| {
                    if self.is_installed(host, s).await? {
                        return Ok(false);
                    }
                    // Built first: no OAuth client fails at once, not after the key wait.
                    let tailnet = self.context.tailnet()?;
                    let prepared = self.prepare(host, s).await?;
                    self.wait_for_key(host, &prepared, &addr.ipv4, s).await?;
                    Cleanup::new(self.context).remove(&tailnet, host, s).await?;
                    self.nixos_anywhere(host, &prepared, &addr.ipv4, s).await?;
                    Ok(true)
                },
                |fresh| if *fresh { "installed" } else { "already installed" }.to_owned(),
            )
            .await
    }

    /// Checks whether `host` is installed: root SSH to it over the tailnet works.
    ///
    /// A fresh machine is not on the tailnet yet. An installed host doesn't accept the
    /// install key. So a wrong "not installed" can't lead to wiping a running host.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::exec`] if `ssh` can't start. A failed connection is `false`.
    pub async fn is_installed(&self, host: &str, step: &Step) -> Result<bool> {
        let command = Command::new(&self.context.manifest.tools.ssh)
            .args(
                ["-o", CONNECT_TIMEOUT]
                    .map(String::from)
                    .into_iter()
                    .chain(self.context.known_hosts.options())
                    .chain([format!("root@{host}"), "true".to_owned()]),
            )
            .build();

        Ok(self.context.executor.exec(&command, step).await?.code == Some(0))
    }

    /// Writes the install key and the secrets of `host` to a private temporary directory
    /// (mode 0700, files 0600). The secrets go to `/var/lib/senn/secrets` on the host.
    async fn prepare(&self, host: &str, step: &Step) -> Result<Prepared> {
        let prepared = Prepared {
            dir: tempfile::tempdir()?,
        };
        let mut private = self
            .context
            .secrets
            .read(&self.context.manifest.install.private_key, step)
            .await?;
        if !private.ends_with('\n') {
            // OpenSSH rejects a private key without a final newline.
            private.push('\n');
        }
        Self::write_private(&prepared.key(), &private)?;
        let dir = prepared.extra().join("var/lib/senn/secrets");
        Self::create_private_dir(&dir)?;
        for (name, reference) in &self.context.manifest.host(host)?.secrets {
            let value = self.context.secrets.read(reference, step).await?;
            Self::write_private(&dir.join(name.as_str()), &value)?;
        }

        Ok(prepared)
    }

    /// Waits until `ipv4` accepts the install key, as long and as often as `senn.herd.install`
    /// says. Only a fresh image or the rescue system does: an installed host refuses it and has
    /// no public SSH. So success proves that the disk of `host` will be wiped, and Senn may
    /// remove what the old install left behind.
    async fn wait_for_key(&self, host: &str, prepared: &Prepared, ipv4: &str, step: &Step) -> Result<()> {
        let wait = &self.context.manifest.install.wait;
        let key = prepared.key().display().to_string();
        let target = format!("root@{ipv4}");
        let command = Command::new(&self.context.manifest.tools.ssh)
            .args([
                "-i",
                &key,
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "IdentityAgent=none",
                "-o",
                "BatchMode=yes",
                "-o",
                CONNECT_TIMEOUT,
                "-o",
                "UserKnownHostsFile=/dev/null",
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                "LogLevel=ERROR",
                &target,
                "true",
            ])
            .build();
        let start = Instant::now();
        loop {
            // A fresh server needs a moment before sshd answers.
            if self.context.executor.exec(&command, step).await?.code == Some(0) {
                return Ok(());
            }
            if start.elapsed() >= wait.timeout() {
                return Err(Error::InstallKeyRefused(host.to_owned()));
            }
            tokio::time::sleep(wait.interval()).await;
        }
    }

    /// Installs NixOS on `host` at `ipv4` with nixos-anywhere, with the files of `prepared`.
    async fn nixos_anywhere(&self, host: &str, prepared: &Prepared, ipv4: &str, step: &Step) -> Result<()> {
        self.context
            .executor
            .run(
                &Command::new(&self.context.manifest.tools.nixos_anywhere)
                    .args([
                        "--flake".to_owned(),
                        format!("{}#{host}", self.context.path.display()),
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
                        "--ssh-option".to_owned(),
                        "BatchMode=yes".to_owned(),
                    ])
                    .build(),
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
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::Herd;
    use crate::event::recorder::Recorder;
    use crate::event::step::Outcome;
    use crate::executor::fake::Fake;
    use crate::flow::world::World;
    use crate::manifest::Manifest;
    use crate::manifest::tests::SAMPLE;

    fn step() -> Step {
        Step::new(step::Kind::Install, Some("cloud-a"))
    }

    /// The permission bits of `path`.
    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn installed_means_reachable_over_the_tailnet() {
        let m = Manifest::parse(SAMPLE).unwrap();

        let up = Fake::new(|_| Some(String::new()));
        let recorder = Recorder::default();
        let context = Context::new(&up, &recorder, Path::new("/herd"), m.clone());
        assert!(
            Install::new(&context)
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
        let context = Context::new(&down, &recorder, Path::new("/herd"), m);
        assert!(
            !Install::new(&context)
                .is_installed("cloud-a", &step())
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn install_runs_nixos_anywhere_with_key_and_host_secrets() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let seen = std::rc::Rc::new(std::cell::RefCell::new(None::<PathBuf>));
        let seen_in_fake = seen.clone();
        // Check the files while nixos-anywhere "runs": they are deleted afterwards.
        let fake = Fake::new(move |command| match command.program.as_str() {
            "backend" => {
                let req: serde_json::Value = serde_json::from_str(command.stdin.as_deref().unwrap()).unwrap();
                let value = format!("value-of-{}", req["ref"].as_str().unwrap());
                Some(serde_json::json!({ "value": value }).to_string())
            },
            "nixos-anywhere" => {
                let arg = |flag: &str| {
                    let i = command.args.iter().position(|a| a == flag).unwrap();
                    PathBuf::from(&command.args[i + 1])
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
        let recorder = Recorder::default();
        let context = Context::new(&fake, &recorder, Path::new("/herd"), m);
        let install = Install::new(&context);

        let prepared = install.prepare("cloud-a", &step()).await.unwrap();
        install
            .nixos_anywhere("cloud-a", &prepared, "1.2.3.4", &step())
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
        for option in [
            "UserKnownHostsFile=/dev/null",
            "StrictHostKeyChecking=no",
            "BatchMode=yes",
        ] {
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
        let mut m = Manifest::parse(SAMPLE).unwrap();
        m.install.wait.timeout = 0;
        let fake = Fake::new(|command| match command.program.as_str() {
            "backend" => Some(r#"{"value":"key"}"#.to_owned()),
            _ => Some(String::new()),
        });
        let recorder = Recorder::default();
        let context = Context::new(&fake, &recorder, Path::new("/herd"), m);
        let install = Install::new(&context);

        let prepared = install.prepare("cloud-a", &step()).await.unwrap();
        install
            .wait_for_key("cloud-a", &prepared, "1.2.3.4", &step())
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
        let mut m = Manifest::parse(SAMPLE).unwrap();
        m.install.wait.timeout = 0;
        let fake = Fake::new(|command| (command.program == "backend").then(|| r#"{"value":"key"}"#.to_owned()));
        let recorder = Recorder::default();
        let context = Context::new(&fake, &recorder, Path::new("/herd"), m);
        let install = Install::new(&context);

        let prepared = install.prepare("cloud-a", &step()).await.unwrap();
        let result = install
            .wait_for_key("cloud-a", &prepared, "1.2.3.4", &step())
            .await;

        assert!(
            matches!(result, Err(Error::InstallKeyRefused(ref h)) if h == "cloud-a"),
            "{result:?}"
        );
        assert!(!fake.programs().contains(&"nixos-anywhere".to_owned()));
    }

    #[tokio::test]
    async fn a_reinstall_removes_the_old_device_after_the_key_check_and_before_the_install() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |_| None);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        let order = World::steps(&fake);
        let key_check = order.iter().position(|s| s == "key check").unwrap();
        let install = order.iter().position(|s| s == "nixos-anywhere").unwrap();
        let delete = order[key_check..install]
            .iter()
            .position(|s| s == "delete device");
        assert!(delete.is_some(), "{order:?}");
    }

    #[tokio::test]
    async fn a_reinstall_and_a_destroy_remove_the_old_host_keys() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".known_hosts"), "cloud-a ssh-ed25519 AAAA\n").unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |_| None);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        let keygens: Vec<_> = fake
            .calls()
            .into_iter()
            .filter(|c| c.program == "ssh-keygen")
            .map(|c| c.args[1].clone())
            .collect();
        assert_eq!(keygens, ["cloud-c", "cloud-a"]);
        let order = World::steps(&fake);
        let install = order.iter().position(|s| s == "nixos-anywhere").unwrap();
        assert_eq!(order[install - 2..install], ["delete device", "ssh-keygen"]);
    }

    #[tokio::test]
    async fn a_host_that_refuses_the_install_key_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".known_hosts"), "cloud-a ssh-ed25519 AAAA\n").unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |command| {
            (command.program == "ssh" && command.args.contains(&"IdentitiesOnly=yes".to_owned())).then_some(None)
        });
        let recorder = Recorder::default();
        let mut herd = Herd::load(&fake, &recorder, dir.path()).await.unwrap();
        herd.context.manifest.install.wait.timeout = 0;

        let result = herd.apply(&|| Ok(true)).await;

        assert!(
            matches!(&result, Err(Error::HostsFailed(h)) if h == &["cloud-a".to_owned()]),
            "{result:?}"
        );
        let touched: Vec<String> = fake
            .calls()
            .into_iter()
            .zip(fake.steps())
            .filter(|(_, s)| s.label() == "install cloud-a")
            .map(|(c, _)| c.program)
            .collect();
        for program in ["curl", "ssh-keygen", "nixos-anywhere"] {
            assert!(!touched.contains(&program.to_owned()), "{program} ran: {touched:?}");
        }
    }

    #[tokio::test]
    async fn without_oauth_an_install_fails_before_waiting_for_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), &World::without_oauth(SAMPLE), World::unchanged);
        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await;

        assert!(matches!(result, Err(Error::HostsFailed(_))), "{result:?}");
        assert!(!World::steps(&fake).contains(&"key check".to_owned()));
        assert!(matches!(
            World::finished(&recorder, "install cloud-a"),
            Outcome::Failed(err) if matches!(*err, Error::TailnetOAuthMissing)
        ));
    }
}
