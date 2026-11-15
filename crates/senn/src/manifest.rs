//! The manifest: everything the CLI needs from a herd, built by Nix as `.#senn-manifest`.
//!
//! It holds tool paths and secret references, never secret values. The Nix side is
//! `nix/outputs.nix`.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::{Command, Executor};
use crate::tools::secrets;

/// The manifest of one herd.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// Name of the herd (`senn.herd.name`).
    pub herd: String,

    /// Store paths of the tools, pinned by the herd's `flake.lock`.
    pub tools: Tools,

    /// The generated OpenTofu config of the core root (`main.tf.json`).
    pub core: PathBuf,

    /// Where the host secrets live (`senn.herd.secrets`).
    pub secrets: Secrets,

    /// How Senn connects to hosts (`senn.herd.ssh`).
    pub ssh: Ssh,

    /// What provisioning with OpenTofu needs (`senn.herd.provision`).
    pub provision: Provision,

    /// The install key and its wait (`senn.herd.install`).
    pub install: Install,

    /// The tags of the hosts, the expiry of their auth keys and the wait for them to join
    /// (`senn.herd.join`).
    pub join: Join,

    /// Hosts by name.
    pub hosts: BTreeMap<String, Host>,

    /// The tailnet settings (`senn.herd.tailnet`).
    pub tailnet: Tailnet,

    /// The log settings.
    pub logs: Logs,

    /// How many hosts Senn installs and configures at the same time; `None` means no limit
    /// (`senn.herd.parallel`).
    pub parallel: Option<NonZeroUsize>,
}

/// The log settings of the herd.
#[derive(Debug, Clone, Deserialize)]
pub struct Logs {
    /// How many log files Senn keeps in `.senn/logs`.
    pub keep: usize,
}

/// Where the host secrets live.
#[derive(Debug, Clone, Deserialize)]
pub struct Secrets {
    /// The directory on every host that holds the host secrets, one file per secret.
    pub dir: String,
}

/// How long to wait for something and how often to check, in seconds.
#[derive(Debug, Clone, Deserialize)]
pub struct Wait {
    /// Seconds to wait before giving up.
    pub timeout: u64,

    /// Seconds between two checks.
    pub interval: u64,
}

impl Wait {
    /// The timeout as a duration.
    #[must_use]
    pub const fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout)
    }

    /// The interval as a duration.
    #[must_use]
    pub const fn interval(&self) -> Duration {
        Duration::from_secs(self.interval)
    }

    /// Runs `check` until it returns `true` or the timeout passes, with the interval between
    /// two checks. Returns `true` if the check passed and `false` after the timeout. The
    /// first check runs at once, and a check always runs before the timeout is read.
    ///
    /// # Errors
    ///
    /// The first error of `check`.
    pub async fn until(&self, mut check: impl AsyncFnMut() -> Result<bool>) -> Result<bool> {
        let start = Instant::now();

        loop {
            if check().await? {
                return Ok(true);
            }

            if start.elapsed() >= self.timeout() {
                return Ok(false);
            }

            tokio::time::sleep(self.interval()).await;
        }
    }
}

/// How Senn connects to hosts over SSH.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ssh {
    /// Seconds one SSH connection may take to connect and authenticate.
    pub connect_timeout: u64,
}

/// The install key of the herd and how long to wait for a fresh server to accept it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Install {
    /// Secret reference to the private half of the install key.
    pub private_key: String,

    /// How long a fresh server may take before it accepts the key.
    #[serde(flatten)]
    pub wait: Wait,
}

/// The tags of the hosts, the auth key of a fresh host and how long to wait for it to join
/// the tailnet.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Join {
    /// Tags every host advertises.
    pub tags: Vec<String>,

    /// Seconds the auth key of one install stays valid if no device uses it.
    pub key_expiry: u64,

    /// How long a fresh host may take to reboot and join the tailnet after its install.
    #[serde(flatten)]
    pub wait: Wait,
}

/// The tailnet settings of the herd.
#[derive(Debug, Clone, Deserialize)]
pub struct Tailnet {
    /// The OAuth client, if the herd has one.
    pub oauth: Option<OAuth>,
}

/// Secret references of a Tailscale OAuth client.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuth {
    /// Reference to the client ID.
    pub client_id: String,

    /// Reference to the client secret.
    pub client_secret: String,
}

/// Paths of the programs Senn runs.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tools {
    /// OpenTofu, with the providers of the herd.
    pub tofu: String,

    /// nixos-anywhere, for the first install.
    pub nixos_anywhere: String,

    /// deploy-rs, for updates.
    pub deploy: String,

    /// The secrets backend (see [`senn-protocol`](https://docs.rs/senn-protocol)).
    pub backend: String,

    /// OpenSSH client.
    pub ssh: String,

    /// curl, for HTTP APIs.
    pub curl: String,

    /// ssh-keygen, to edit the herd's known hosts.
    pub ssh_keygen: String,
}

/// Secret references for provisioning with OpenTofu.
#[derive(Debug, Clone, Deserialize)]
pub struct Provision {
    /// Reference to the passphrase for state encryption.
    pub passphrase: String,

    /// Environment variable name to secret reference, for providers (for example `HCLOUD_TOKEN`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// One host of the herd.
#[derive(Debug, Clone, Deserialize)]
pub struct Host {
    /// File name in [`Secrets::dir`] to secret reference.
    #[serde(default)]
    pub secrets: BTreeMap<secrets::Name, String>,
}

impl Manifest {
    /// Parses a manifest from JSON.
    ///
    /// # Errors
    ///
    /// [`Error::Json`] if the JSON doesn't match the manifest format.
    pub fn parse(json: &str) -> Result<Self> {
        Ok(serde_json::from_str(json)?)
    }

    /// Builds `.#senn-manifest` in the herd flake at `herd` and reads it.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`] if `nix build` fails, [`Error::Io`] if the result can't be
    /// read, and the errors of [`Manifest::parse`].
    pub async fn load<E: Executor>(executor: &E, herd: &Path, step: &Step) -> Result<Self> {
        let path = executor
            .run(
                &Command::new("nix")
                    .args(["build", ".#senn-manifest", "--no-link", "--print-out-paths"])
                    .cwd(herd)
                    .capture()
                    .build(),
                step,
            )
            .await?;

        Self::parse(&std::fs::read_to_string(path.trim())?)
    }

    /// The host called `name`.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownHost`] if the herd has no such host.
    pub fn host(&self, name: &str) -> Result<&Host> {
        self.hosts
            .get(name)
            .ok_or_else(|| Error::UnknownHost(name.to_owned()))
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
pub(crate) mod tests {
    use super::*;
    use crate::event::step;

    /// A manifest in the format `nix/outputs.nix` produces.
    pub const SAMPLE: &str = r#"{
      "herd": "fixture",
      "tools": { "tofu": "tofu", "nixosAnywhere": "nixos-anywhere", "deploy": "deploy", "backend": "backend", "ssh": "ssh", "curl": "curl", "sshKeygen": "ssh-keygen" },
      "core": "/tmp/main.tf.json",
      "secrets": { "dir": "/var/lib/senn/secrets" },
      "provision": { "passphrase": "op://v/tofu/passphrase", "env": { "HCLOUD_TOKEN": "op://v/hetzner/token" } },
      "ssh": { "connectTimeout": 5 },
      "install": { "privateKey": "op://v/install/key", "timeout": 180, "interval": 10 },
      "join": { "tags": ["tag:server"], "keyExpiry": 86400, "timeout": 600, "interval": 10 },
      "tailnet": { "oauth": { "clientId": "op://v/ts-admin/id", "clientSecret": "op://v/ts-admin/secret" } },
      "logs": { "keep": 20 },
      "parallel": null,
      "hosts": { "cloud-a": { "secrets": { "api-token": "op://v/api/token" } } }
    }"#;

    #[test]
    fn parses_the_nix_manifest() {
        let m = Manifest::parse(SAMPLE).unwrap();

        assert_eq!(m.herd, "fixture");
        assert_eq!(m.tailnet.oauth.as_ref().unwrap().client_id, "op://v/ts-admin/id");
        assert_eq!(m.install.private_key, "op://v/install/key");
        assert_eq!(m.ssh.connect_timeout, 5);
        assert_eq!(m.install.wait.timeout, 180);
        assert_eq!(m.secrets.dir, "/var/lib/senn/secrets");
        assert_eq!(m.join.wait.timeout, 600);
        assert_eq!(m.join.key_expiry, 86400);
        assert_eq!(m.logs.keep, 20);
        assert_eq!(m.parallel, None);
        assert_eq!(m.tools.nixos_anywhere, "nixos-anywhere");
        assert_eq!(m.join.tags, ["tag:server"]);
        assert_eq!(m.provision.env["HCLOUD_TOKEN"], "op://v/hetzner/token");
        assert_eq!(m.host("cloud-a").unwrap().secrets["api-token"], "op://v/api/token");
    }

    #[test]
    fn unsafe_secret_names_fail_the_parse() {
        let json = SAMPLE.replace("api-token", "../etc/passwd");
        let err = Manifest::parse(&json).unwrap_err().to_string();

        assert!(err.contains("invalid JSON"), "{err}");
    }

    #[test]
    fn unknown_host_is_an_error() {
        let m = Manifest::parse(SAMPLE).unwrap();

        assert!(matches!(m.host("nope"), Err(Error::UnknownHost(h)) if h == "nope"));
    }

    #[tokio::test]
    async fn until_checks_until_the_check_passes_or_the_timeout_passes() {
        let checks = std::cell::Cell::new(0);
        let patient = Wait {
            timeout: 60,
            interval: 0,
        };
        let impatient = Wait {
            timeout: 0,
            interval: 0,
        };

        // The third check passes.
        let passed = patient
            .until(async || {
                checks.set(checks.get() + 1);
                Ok(checks.get() >= 3)
            })
            .await
            .unwrap();

        assert!(passed);
        assert_eq!(checks.get(), 3);

        let passed = impatient.until(async || Ok(false)).await.unwrap();

        assert!(!passed, "a timeout of zero still checks once, then gives up");
    }

    #[tokio::test]
    async fn load_builds_the_manifest_with_nix() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("manifest.json");

        std::fs::write(&file, SAMPLE).unwrap();
        let path = file.display().to_string();

        let fake = crate::executor::fake::Fake::new(move |_| Some(format!("{path}\n")));
        let m = Manifest::load(&fake, Path::new("/herd"), &Step::new(step::Kind::Evaluate, None))
            .await
            .unwrap();

        assert_eq!(m.herd, "fixture");

        let call = &fake.calls()[0];

        assert_eq!(call.program, "nix");
        assert_eq!(
            call.args,
            ["build", ".#senn-manifest", "--no-link", "--print-out-paths"]
        );
        assert_eq!(call.cwd.as_deref(), Some(Path::new("/herd")));
    }
}
