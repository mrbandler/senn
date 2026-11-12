//! Runs OpenTofu on the generated roots of a herd, such as the core root in `<herd>/.senn/core`.
//!
//! Provider secrets go into the environment of each `tofu` call, never into files. State
//! and plan files are encrypted with a key derived from the herd's tofu passphrase.

pub mod plan;
pub mod root;

use std::path::Path;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::Executor;
use crate::manifest::Provision;
use crate::tools::secrets::Secrets;
use root::Root;

/// The name of the core root output with the addresses of each host.
const HOSTS: &str = "hosts";

/// The file of the generated config in a root.
const CONFIG: &str = "main.tf.json";

/// The file of the saved plan in a root.
const PLAN: &str = "senn.plan";

/// OpenTofu, the bare tool. [`Tofu::prepare`] gives a root to run it in.
pub struct Tofu<'a, E: Executor> {
    /// Runs tofu.
    executor: &'a E,

    /// The tofu program.
    program: String,
}

/// The addresses of one host, from the `hosts` output of the core root.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Addresses {
    /// Public IPv4 address.
    pub ipv4: String,

    /// Public IPv6 address.
    pub ipv6: String,
}

impl<'a, E: Executor> Tofu<'a, E> {
    /// The fewest characters OpenTofu accepts in a PBKDF2 passphrase. This is OpenTofu's rule,
    /// not a herd setting.
    const PASSPHRASE_MIN: usize = 16;

    /// The tofu `program` (the `tofu` path of the manifest).
    #[must_use]
    pub fn new(executor: &'a E, program: &str) -> Self {
        Self {
            executor,
            program: program.to_owned(),
        }
    }

    /// Writes the generated `config` to `<dir>/main.tf.json` and resolves the provider
    /// secrets and the state passphrase of `provision` through `secrets`.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Io`] if the directory or the config can't be written,
    /// [`crate::Error::PassphraseTooShort`] if the state passphrase is too short for OpenTofu,
    /// and the errors of [`Secrets::read`].
    pub async fn prepare(
        &self,
        dir: &Path,
        config: &Path,
        provision: &Provision,
        secrets: &Secrets<'_, E>,
        step: &Step,
    ) -> Result<Root<'_, E>> {
        std::fs::create_dir_all(dir)?;

        // The store copy is read-only; write a fresh file so tofu can replace it later.
        let contents = std::fs::read(config)?;
        let file = dir.join(CONFIG);
        std::fs::write(file, contents)?;

        let mut env = Vec::with_capacity(provision.env.len() + 1);
        for (name, reference) in &provision.env {
            let value = secrets.read(reference, step).await?;
            env.push((name.clone(), value));
        }

        let passphrase = secrets.read(&provision.passphrase, step).await?;
        if passphrase.chars().count() < Self::PASSPHRASE_MIN {
            return Err(Error::PassphraseTooShort {
                min: Self::PASSPHRASE_MIN,
            });
        }

        let encryption = Self::encryption_config(&passphrase);
        env.push(("TF_ENCRYPTION".to_owned(), encryption));

        Ok(Root::new(self, dir.to_owned(), env))
    }

    /// Builds the `TF_ENCRYPTION` value: state and plan encrypted with AES-GCM and a PBKDF2
    /// key derived from `passphrase`. `enforced` stops tofu from ever writing them unencrypted.
    ///
    /// The passphrase is escaped for an HCL string, including the template sequences `${`
    /// and `%{`. [`Tofu::prepare`] checks its length.
    fn encryption_config(passphrase: &str) -> String {
        let escaped = passphrase
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace("${", "$${")
            .replace("%{", "%%{");
        format!(
            r#"key_provider "pbkdf2" "senn" {{
      passphrase = "{escaped}"
    }}
    method "aes_gcm" "senn" {{
      keys = key_provider.pbkdf2.senn
    }}
    state {{
      method   = method.aes_gcm.senn
      enforced = true
    }}
    plan {{
      method   = method.aes_gcm.senn
      enforced = true
    }}
    "#
        )
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::event::step;
    use crate::executor::Command;
    use crate::executor::fake::Fake;
    use crate::manifest::Manifest;
    use crate::manifest::tests::SAMPLE;

    /// The step of the tofu calls in these tests.
    pub fn step() -> Step {
        Step::new(step::Kind::Plan, None)
    }

    /// The sample manifest with a core config in `dir`.
    pub fn manifest_with_core(dir: &Path) -> Manifest {
        let core = dir.join("core.json");
        std::fs::write(&core, r#"{"resource":{}}"#).unwrap();
        let mut m = Manifest::parse(SAMPLE).unwrap();
        m.core = core;
        m
    }

    /// Answers the backend with a passphrase, `tofu output` with one host and other tofu
    /// calls with nothing.
    pub fn respond(command: &Command) -> Option<String> {
        match (command.program.as_str(), command.args.first().map(String::as_str)) {
            ("backend", _) => Some(r#"{"value":"passphrase-0123456789"}"#.to_owned()),
            ("tofu", Some("output")) => Some(r#"{"cloud-a":{"ipv4":"1.2.3.4","ipv6":"2a01::1"}}"#.to_owned()),
            ("tofu", _) => Some(String::new()),
            _ => None,
        }
    }

    #[tokio::test]
    async fn prepare_writes_config_and_resolves_secrets_into_env() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest_with_core(dir.path());
        let fake = Fake::new(respond);
        let secrets = Secrets::new(&fake, "backend");
        let tofu = Tofu::new(&fake, "tofu");
        let root = dir.path().join(".senn").join("core");

        let core = tofu
            .prepare(&root, &m.core, &m.provision, &secrets, &step())
            .await
            .unwrap();
        core.init(&step()).await.unwrap();

        let written = std::fs::read_to_string(root.join("main.tf.json")).unwrap();
        assert_eq!(written, r#"{"resource":{}}"#);
        let init = fake
            .calls()
            .into_iter()
            .find(|c| c.program == "tofu")
            .unwrap();
        assert_eq!(init.args, ["init", "-input=false"]);
        assert_eq!(init.cwd.as_deref(), Some(root.as_path()));
        let env: BTreeMap<_, _> = init.env.into_iter().collect();
        assert_eq!(env["HCLOUD_TOKEN"], "passphrase-0123456789");
        assert!(env["TF_ENCRYPTION"].contains("passphrase-0123456789"));
    }

    #[tokio::test]
    async fn prepare_refuses_a_short_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest_with_core(dir.path());
        let fake =
            Fake::new(|command| (command.program == "backend").then(|| r#"{"value":"fifteen-chars-x"}"#.to_owned()));
        let secrets = Secrets::new(&fake, "backend");
        let tofu = Tofu::new(&fake, "tofu");

        let result = tofu
            .prepare(dir.path(), &m.core, &m.provision, &secrets, &step())
            .await;

        assert!(matches!(result, Err(Error::PassphraseTooShort { min: 16 })));
    }

    #[test]
    fn encryption_config_escapes_the_passphrase() {
        let hcl = Tofu::<Fake>::encryption_config(r#"a"b\c${d}%{e}"#);
        assert!(hcl.contains(r#"passphrase = "a\"b\\c$${d}%%{e}""#), "{hcl}");
        assert!(hcl.contains("enforced = true"), "{hcl}");
    }
}
