//! Runs OpenTofu on the generated core root in `<herd>/.senn/core`.
//!
//! Provider secrets go into the environment of each `tofu` call, never into files. State
//! and plan files are encrypted with a key derived from the herd's tofu passphrase.

pub mod plan;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::{Command, Executor};
use crate::manifest::Manifest;
use crate::tools::secrets::Secrets;

/// OpenTofu, ready to run in the core root of one herd.
pub struct Tofu<'a, E: Executor> {
    /// Runs tofu.
    executor: &'a E,

    /// The tofu program.
    program: String,

    /// The core root directory.
    dir: PathBuf,

    /// Resolved provider secrets and `TF_ENCRYPTION`. Never log these.
    env: Vec<(String, String)>,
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
    /// Writes the generated config to `<herd>/.senn/core/main.tf.json` and resolves the
    /// provider secrets and the state passphrase through `secrets`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] if the directory or the config can't be written, and the errors of
    /// [`Secrets::read`].
    pub async fn prepare(
        executor: &'a E,
        manifest: &Manifest,
        secrets: &Secrets<'_, E>,
        herd: &Path,
        step: &Step,
    ) -> Result<Self> {
        let dir = herd.join(".senn").join("core");
        std::fs::create_dir_all(&dir)?;
        // The store copy is read-only; write a fresh file so tofu can replace it later.
        std::fs::write(dir.join("main.tf.json"), std::fs::read(&manifest.core)?)?;

        let mut env = Vec::with_capacity(manifest.provision.env.len() + 1);
        for (name, reference) in &manifest.provision.env {
            env.push((name.clone(), secrets.read(reference, step).await?));
        }
        let passphrase = secrets.read(&manifest.provision.passphrase, step).await?;
        env.push(("TF_ENCRYPTION".to_owned(), Self::encryption_config(&passphrase)));

        Ok(Self {
            executor,
            program: manifest.tools.tofu.clone(),
            dir,
            env,
        })
    }

    /// A tofu call with `args` in the core root.
    fn command(&self, args: &[&str]) -> Command {
        Command::new(&self.program)
            .args(args.iter().copied())
            .env(self.env.clone())
            .cwd(&self.dir)
            .build()
    }

    /// Like [`Tofu::command`], with the output captured.
    fn captured(&self, args: &[&str]) -> Command {
        Command {
            capture: true,
            ..self.command(args)
        }
    }

    /// Runs `tofu init`.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`].
    pub async fn init(&self, step: &Step) -> Result<()> {
        self.executor
            .run(&self.command(&["init", "-input=false"]), step)
            .await
            .map(drop)
    }

    /// Plans into `senn.plan` and returns whether there are changes.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::exec`], and [`Error::Failed`] if tofu exits with a code
    /// other than 0 (no changes) or 2 (changes).
    pub async fn plan(&self, step: &Step) -> Result<bool> {
        let command = self.command(&["plan", "-input=false", "-detailed-exitcode", "-out=senn.plan"]);
        match self.executor.exec(&command, step).await?.code {
            Some(0) => Ok(false),
            Some(2) => Ok(true),
            code => Err(Error::Failed {
                program: self.program.clone(),
                code,
            }),
        }
    }

    /// The saved plan as JSON (`tofu show -json senn.plan`), captured.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`].
    pub async fn show_json(&self, step: &Step) -> Result<String> {
        self.executor
            .run(&self.captured(&["show", "-json", "senn.plan"]), step)
            .await
    }

    /// The saved plan as text without colors (`tofu show -no-color senn.plan`), captured.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`].
    pub async fn show_text(&self, step: &Step) -> Result<String> {
        self.executor
            .run(&self.captured(&["show", "-no-color", "senn.plan"]), step)
            .await
    }

    /// Applies `senn.plan`, exactly what [`Tofu::plan`] showed.
    ///
    /// On Ctrl-C tofu is not killed: the terminal's SIGINT reaches it too, and it stops on
    /// its own and saves its state. Senn keeps reading its output until it ends, so it can.
    /// A second Ctrl-C exits Senn at once, and tofu may then end before it saves its state.
    /// A killed apply can leave servers that no state knows.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`].
    pub async fn apply(&self, step: &Step) -> Result<()> {
        self.executor
            .run(
                &Command {
                    keep_on_drop: true,
                    ..self.command(&["apply", "-input=false", "senn.plan"])
                },
                step,
            )
            .await
            .map(drop)
    }

    /// Reads the `hosts` output: host name to addresses.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`], and [`Error::Json`] if the output has another shape.
    pub async fn hosts(&self, step: &Step) -> Result<BTreeMap<String, Addresses>> {
        let out = self
            .executor
            .run(&self.captured(&["output", "-json", "hosts"]), step)
            .await?;
        Ok(serde_json::from_str(&out)?)
    }

    /// Builds the `TF_ENCRYPTION` value: state and plan encrypted with AES-GCM and a PBKDF2
    /// key derived from `passphrase`. `enforced` stops tofu from ever writing them unencrypted.
    ///
    /// The passphrase is escaped for an HCL string, including the template sequences `${`
    /// and `%{`. OpenTofu requires at least 16 characters.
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
mod tests {
    use super::*;
    use crate::event::step;
    use crate::executor::Output;
    use crate::executor::fake::Fake;
    use crate::manifest::tests::SAMPLE;

    fn step() -> Step {
        Step::new(step::Kind::Plan, None)
    }

    fn manifest_with_core(dir: &Path) -> Manifest {
        let core = dir.join("core.json");
        std::fs::write(&core, r#"{"resource":{}}"#).unwrap();
        let mut m = Manifest::parse(SAMPLE).unwrap();
        m.core = core;
        m
    }

    fn respond(command: &Command) -> Option<String> {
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

        let tofu = Tofu::prepare(&fake, &m, &secrets, dir.path(), &step())
            .await
            .unwrap();
        tofu.init(&step()).await.unwrap();

        let core = dir.path().join(".senn").join("core");
        let written = std::fs::read_to_string(core.join("main.tf.json")).unwrap();
        assert_eq!(written, r#"{"resource":{}}"#);
        let init = fake
            .calls()
            .into_iter()
            .find(|c| c.program == "tofu")
            .unwrap();
        assert_eq!(init.args, ["init", "-input=false"]);
        assert_eq!(init.cwd.as_deref(), Some(core.as_path()));
        let env: BTreeMap<_, _> = init.env.into_iter().collect();
        assert_eq!(env["HCLOUD_TOKEN"], "passphrase-0123456789");
        assert!(env["TF_ENCRYPTION"].contains("passphrase-0123456789"));
    }

    #[tokio::test]
    async fn plan_reports_changes_from_the_detailed_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest_with_core(dir.path());
        let code = std::rc::Rc::new(std::cell::Cell::new(2));
        let c = code.clone();
        let fake = FakeCode::new(move |command| if command.program == "tofu" { c.get() } else { 0 });
        let secrets = Secrets::new(&fake, "backend");
        let tofu = Tofu::prepare(&fake, &m, &secrets, dir.path(), &step())
            .await
            .unwrap();

        assert!(tofu.plan(&step()).await.unwrap());
        code.set(0);
        assert!(!tofu.plan(&step()).await.unwrap());
        code.set(1);
        assert!(tofu.plan(&step()).await.is_err());
    }

    #[tokio::test]
    async fn hosts_parses_the_output() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest_with_core(dir.path());
        let fake = Fake::new(respond);
        let secrets = Secrets::new(&fake, "backend");

        let hosts = Tofu::prepare(&fake, &m, &secrets, dir.path(), &step())
            .await
            .unwrap()
            .hosts(&step())
            .await
            .unwrap();

        assert_eq!(hosts["cloud-a"].ipv4, "1.2.3.4");
        assert_eq!(hosts["cloud-a"].ipv6, "2a01::1");
    }

    #[tokio::test]
    async fn show_json_captures_the_saved_plan() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest_with_core(dir.path());
        let fake = Fake::new(respond);
        let secrets = Secrets::new(&fake, "backend");
        let tofu = Tofu::prepare(&fake, &m, &secrets, dir.path(), &step())
            .await
            .unwrap();

        tofu.show_json(&step()).await.unwrap();
        tofu.show_text(&step()).await.unwrap();

        let calls: Vec<_> = fake
            .calls()
            .into_iter()
            .filter(|c| c.program == "tofu")
            .collect();
        assert_eq!(calls[0].args, ["show", "-json", "senn.plan"]);
        assert_eq!(calls[1].args, ["show", "-no-color", "senn.plan"]);
        assert!(calls.iter().all(|c| c.capture));
    }

    #[tokio::test]
    async fn only_apply_keeps_running_on_ctrl_c() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest_with_core(dir.path());
        let fake = Fake::new(respond);
        let secrets = Secrets::new(&fake, "backend");
        let tofu = Tofu::prepare(&fake, &m, &secrets, dir.path(), &step())
            .await
            .unwrap();

        tofu.init(&step()).await.unwrap();
        tofu.plan(&step()).await.ok();
        tofu.show_json(&step()).await.unwrap();
        tofu.show_text(&step()).await.unwrap();
        tofu.apply(&step()).await.unwrap();
        tofu.hosts(&step()).await.unwrap();

        let kept: Vec<_> = fake
            .calls()
            .into_iter()
            .filter(|c| c.program == "tofu")
            .map(|c| (c.args[0].clone(), c.keep_on_drop))
            .collect();
        assert_eq!(
            kept,
            [
                ("init".to_owned(), false),
                ("plan".to_owned(), false),
                ("show".to_owned(), false),
                ("show".to_owned(), false),
                ("apply".to_owned(), true),
                ("output".to_owned(), false),
            ]
        );
    }

    #[test]
    fn encryption_config_escapes_the_passphrase() {
        let hcl = Tofu::<Fake>::encryption_config(r#"a"b\c${d}%{e}"#);
        assert!(hcl.contains(r#"passphrase = "a\"b\\c$${d}%%{e}""#), "{hcl}");
        assert!(hcl.contains("enforced = true"), "{hcl}");
    }

    /// Like `Fake`, but answers with an exit code. Backend calls get a valid response.
    struct FakeCode(Box<dyn Fn(&Command) -> i32>);

    impl FakeCode {
        fn new(f: impl Fn(&Command) -> i32 + 'static) -> Self {
            Self(Box::new(f))
        }
    }

    #[allow(clippy::unused_async_trait_impl, reason = "a fake answers at once")]
    impl Executor for FakeCode {
        async fn exec(&self, command: &Command, _step: &Step) -> Result<Output> {
            let stdout = if command.program == "backend" {
                r#"{"value":"v"}"#.to_owned()
            } else {
                String::new()
            };
            Ok(Output {
                code: Some((self.0)(command)),
                stdout,
            })
        }
    }
}
