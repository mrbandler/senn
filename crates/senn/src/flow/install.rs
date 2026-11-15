//! First install of a host with nixos-anywhere.
//!
//! Runs outside of OpenTofu, so no secret ever enters the tofu state. The install key and
//! the host secrets exist only in a private temporary directory during the install.

use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::cleanup::Cleanup;
use super::context::Context;
use super::job::Job;
use crate::error::{Error, Result};
use crate::event::{Step, step};
use crate::executor::{Command, Executor};
use crate::tools::ssh::{Fresh, Ssh};
use crate::tools::tofu::Addresses;

/// The file in `senn.herd.secrets.dir` that tailscaled joins the tailnet with, see
/// `nix/base.nix`.
const AUTH_KEY: &str = "tailscale-authkey";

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

/// Installs one host of a herd.
pub struct Install<'a, E: Executor> {
    /// The shared state of the herd.
    context: &'a Context<'a, E>,

    /// The host to install.
    host: &'a str,

    /// The public addresses of the host.
    addr: &'a Addresses,
}

impl<'a, E: Executor> Install<'a, E> {
    /// The Install job of `host` at `addr` in the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E>, host: &'a str, addr: &'a Addresses) -> Self {
        Self { context, host, addr }
    }

    /// Writes the install key to a private temporary directory (mode 0700, file 0600).
    ///
    /// - `step`: the step the read of the install key belongs to.
    ///
    /// Returns the directory with the key. Dropping it deletes the directory.
    async fn prepare(&self, step: &Step) -> Result<Prepared> {
        let prepared = Prepared {
            dir: tempfile::tempdir()?,
        };

        let mut private = self
            .context
            .secrets
            .read(&self.context.manifest.install.private_key, step)
            .await?;

        if !private.ends_with('\n') {
            private.push('\n'); // OpenSSH rejects a private key without a final newline.
        }

        Self::write_private(&prepared.key(), &private)?;

        Ok(prepared)
    }

    /// Writes the secrets of the host and a new auth key next to the install key in `prepared`
    /// (directory 0700, files 0600). nixos-anywhere copies them to `senn.herd.secrets.dir` on
    /// the host.
    ///
    /// Runs only after the server accepts the install key, so a refused host costs no secret
    /// and no key.
    ///
    /// - `prepared`: the directory of [`Install::prepare`] that gets the secrets.
    /// - `step`: the step the secret reads belong to.
    async fn add_secrets(&self, prepared: &Prepared, step: &Step) -> Result<()> {
        let secrets = Path::new(&self.context.manifest.secrets.dir);
        let relative = secrets.strip_prefix("/").unwrap_or(secrets); // Joining an absolute path drops `extra`.
        let dir = prepared.extra().join(relative);
        Self::create_private_dir(&dir)?;

        for (name, reference) in &self.context.manifest.host(self.host)?.secrets {
            let value = self.context.secrets.read(reference, step).await?;
            Self::write_private(&dir.join(name.as_str()), &value)?;
        }

        // Last, so a failed secret read creates no key.
        let expiry = self.context.manifest.join.key_expiry;
        let key = self
            .context
            .tailnet()?
            .create_key(&self.context.secrets, expiry, step)
            .await?;
        Self::write_private(&dir.join(AUTH_KEY), &key)?;

        Ok(())
    }

    /// Waits until the IPv4 address of the host accepts the install key, as long and as often
    /// as `senn.herd.install` says. Only a fresh image or the rescue system does: an installed
    /// host refuses it and has no public SSH. So success proves that the disk of the host will
    /// be wiped, and Senn may remove what the old install left behind.
    async fn wait_for_key(&self, fresh: &Ssh<'_, E, Fresh>, step: &Step) -> Result<()> {
        let wait = &self.context.manifest.install.wait;

        // A fresh server needs a moment before sshd answers.
        let accepted = wait
            .until(async || fresh.probe(&self.addr.ipv4, step).await)
            .await?;

        if accepted {
            Ok(())
        } else {
            Err(Error::InstallKeyRefused(self.host.to_owned()))
        }
    }

    /// Installs NixOS on the host at its IPv4 address with nixos-anywhere, logged in like
    /// `fresh`, with the files of `prepared`.
    async fn nixos_anywhere(&self, fresh: &Ssh<'_, E, Fresh>, prepared: &Prepared, step: &Step) -> Result<()> {
        let flake = format!("{}#{}", self.context.layout.herd().display(), self.host);
        let login = fresh.login(&self.addr.ipv4);
        let key = prepared.key().display().to_string();
        let extra = prepared.extra().display().to_string();

        let connect_timeout = fresh.connect_timeout();

        let options = Fresh::NO_KNOWN_HOSTS
            .into_iter()
            .chain([connect_timeout.as_str()])
            .flat_map(|option| ["--ssh-option", option]);

        let args = [
            "--flake",
            &flake,
            "--target-host",
            &login,
            "-i",
            &key,
            "--extra-files",
            &extra,
            "--build-on",
            "remote",
        ]
        .into_iter()
        .chain(options);

        let command = &Command::new(&self.context.manifest.tools.nixos_anywhere)
            .args(args)
            .build();

        self.context.executor.run(command, step).await.map(drop)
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

impl<E: Executor> Job for Install<'_, E> {
    type Output = bool;

    fn step(&self) -> Step {
        Step::new(step::Kind::Install, Some(self.host))
    }

    /// Installs the host if it is not on the tailnet and returns whether it did. Once the
    /// server accepts the install key, what an old install of the host left behind is removed
    /// first.
    ///
    /// # Errors
    ///
    /// The errors of [`crate::tools::ssh::Ssh::probe`] and [`Cleanup::remove`],
    /// the errors of [`crate::tools::secrets::Secrets::read`] and
    /// [`crate::tools::tailnet::Tailnet::create_key`], [`Error::UnknownHost`] and
    /// [`Error::Io`] while the install files are written, [`Error::InstallKeyRefused`] if the
    /// key is still refused after the timeout, and the errors of [`Executor::run`] if ssh can't
    /// start or nixos-anywhere fails.
    async fn run(&self, step: &Step) -> Result<bool> {
        if self.context.ssh.probe(self.host, step).await? {
            return Ok(false);
        }

        let prepared = self.prepare(step).await?;
        let fresh = self.context.fresh_ssh(prepared.key());
        self.wait_for_key(&fresh, step).await?;

        // Before the cleanup, so a failed secret read leaves the old install alone.
        self.add_secrets(&prepared, step).await?;

        Cleanup::new(self.context, self.host).remove(step).await?;

        self.nixos_anywhere(&fresh, &prepared, step).await?;

        Ok(true)
    }

    fn summary(&self, fresh: &bool) -> Option<String> {
        let summary = if *fresh { "installed" } else { "already installed" };

        Some(summary.to_owned())
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::Herd;
    use crate::event::recorder::Recorder;
    use crate::executor::fake::Fake;
    use crate::flow::world::World;
    use crate::manifest::Manifest;
    use crate::manifest::tests::SAMPLE;

    fn step() -> Step {
        Step::new(step::Kind::Install, Some("cloud-a"))
    }

    /// The addresses of `cloud-a` in the tests.
    fn addr() -> Addresses {
        Addresses {
            ipv4: "1.2.3.4".to_owned(),
            ipv6: "2a01::1".to_owned(),
        }
    }

    /// The permission bits of `path`.
    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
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
            "curl" if command.stdin.as_deref().unwrap().contains("/oauth/token") => {
                Some("{\"access_token\":\"tok\"}\n200".to_owned())
            },
            "curl" => Some("{\"key\":\"tskey-auth-k1\"}\n200".to_owned()),
            "nixos-anywhere" => {
                let arg = |flag: &str| {
                    let i = command.args.iter().position(|a| a == flag).unwrap();
                    PathBuf::from(&command.args[i + 1])
                };
                let key = arg("-i");
                assert_eq!(std::fs::read_to_string(&key).unwrap(), "value-of-op://v/install/key\n");
                let dir = arg("--extra-files").join("var/lib/senn/secrets");
                let secret = dir.join("api-token");
                assert_eq!(std::fs::read_to_string(&secret).unwrap(), "value-of-op://v/api/token");
                let auth_key = dir.join("tailscale-authkey");
                assert_eq!(std::fs::read_to_string(&auth_key).unwrap(), "tskey-auth-k1");
                assert_eq!(mode(&key), 0o600);
                assert_eq!(mode(&secret), 0o600);
                assert_eq!(mode(&auth_key), 0o600);
                assert_eq!(mode(&dir), 0o700);
                *seen_in_fake.borrow_mut() = Some(key);
                Some(String::new())
            },
            _ => None,
        });
        let context = Context::new(&fake, Path::new("/herd"), m);
        let addr = addr();
        let install = Install::new(&context, "cloud-a", &addr);

        let prepared = install.prepare(&step()).await.unwrap();
        install.add_secrets(&prepared, &step()).await.unwrap();
        let fresh = context.fresh_ssh(prepared.key());
        install
            .nixos_anywhere(&fresh, &prepared, &step())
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
            "ConnectTimeout=5",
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
        let context = Context::new(&fake, Path::new("/herd"), m);
        let addr = addr();
        let install = Install::new(&context, "cloud-a", &addr);

        let prepared = install.prepare(&step()).await.unwrap();
        let fresh = context.fresh_ssh(prepared.key());
        install.wait_for_key(&fresh, &step()).await.unwrap();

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
        let context = Context::new(&fake, Path::new("/herd"), m);
        let addr = addr();
        let install = Install::new(&context, "cloud-a", &addr);

        let prepared = install.prepare(&step()).await.unwrap();
        let fresh = context.fresh_ssh(prepared.key());
        let result = install.wait_for_key(&fresh, &step()).await;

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
            .apply(async || Ok(true))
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
            .apply(async || Ok(true))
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

        let result = herd.apply(async || Ok(true)).await;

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
        let host_secret_read = fake.calls().iter().any(|c| {
            c.program == "backend"
                && c.stdin
                    .as_deref()
                    .is_some_and(|s| s.contains("op://v/api/token"))
        });
        assert!(!host_secret_read, "a host secret was read for a refused host");
    }
}
