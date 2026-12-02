//! One prepared tofu root: the tofu calls on it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::{Addresses, HOSTS, PLAN, Tofu};
use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::{Command, Executor};

/// The exit code of `tofu plan -detailed-exitcode` for a plan without changes.
const NO_CHANGES: i32 = 0;

/// The exit code of `tofu plan -detailed-exitcode` for a plan with changes.
const CHANGES: i32 = 2;

/// A tofu root with its config written and its secrets resolved, from [`Tofu::prepare`].
pub struct Root<'a, E: Executor> {
    /// The tofu tool.
    tofu: &'a Tofu<'a, E>,

    /// The root directory.
    dir: PathBuf,

    /// Resolved provider secrets and `TF_ENCRYPTION`. Never log these.
    env: Vec<(String, String)>,
}

impl<'a, E: Executor> Root<'a, E> {
    /// The root in `dir`, run by `tofu` with the environment `env` for each call.
    pub(super) const fn new(tofu: &'a Tofu<'a, E>, dir: PathBuf, env: Vec<(String, String)>) -> Self {
        Self { tofu, dir, env }
    }

    /// A tofu call with `args` in the root.
    fn command(&self, args: &[&str]) -> Command {
        Command::new(&self.tofu.program)
            .args(args.iter().copied())
            .env(self.env.clone())
            .cwd(&self.dir)
            .build()
    }

    /// Like [`Root::command`], with the output captured.
    fn captured(&self, args: &[&str]) -> Command {
        Command {
            capture: true,
            ..self.command(args)
        }
    }

    /// Runs `tofu init`. Nix pins the providers, so `-upgrade` writes their versions into the
    /// lock file; without it, a nixpkgs update stops `init` on the old versions.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`].
    pub async fn init(&self, step: &Step) -> Result<()> {
        let command = self.command(&["init", "-input=false", "-upgrade"]);
        self.tofu.executor.run(&command, step).await.map(drop)
    }

    /// Plans into `senn.plan` and returns whether there are changes.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::exec`], and [`Error::Failed`] if tofu exits with a code
    /// other than 0 (no changes) or 2 (changes).
    pub async fn plan(&self, step: &Step) -> Result<bool> {
        let flag = format!("-out={PLAN}");
        let command = self.command(&["plan", "-input=false", "-detailed-exitcode", &flag]);

        match self.tofu.executor.exec(&command, step).await?.code {
            Some(NO_CHANGES) => Ok(false),
            Some(CHANGES) => Ok(true),
            code => Err(Error::Failed {
                program: self.tofu.program.clone(),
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
        let command = self.captured(&["show", "-json", PLAN]);
        self.tofu.executor.run(&command, step).await
    }

    /// The saved plan as text without colors (`tofu show -no-color senn.plan`), captured.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`].
    pub async fn show_text(&self, step: &Step) -> Result<String> {
        let command = self.captured(&["show", "-no-color", PLAN]);
        self.tofu.executor.run(&command, step).await
    }

    /// Applies `senn.plan`, exactly what [`Root::plan`] showed.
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
        let command = Command {
            keep_on_drop: true,
            ..self.command(&["apply", "-input=false", PLAN])
        };

        self.tofu.executor.run(&command, step).await.map(drop)
    }

    /// Reads the `hosts` output: host name to addresses.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`], and [`Error::Json`] if the output has another shape.
    pub async fn hosts(&self, step: &Step) -> Result<BTreeMap<String, Addresses>> {
        let command = self.captured(&["output", "-json", HOSTS]);
        let result = self.tofu.executor.run(&command, step).await?;

        Ok(serde_json::from_str(&result)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::Output;
    use crate::executor::fake::Fake;
    use crate::tools::secrets::Secrets;
    use crate::tools::tofu::tests::{manifest_with_core, respond, step};

    #[tokio::test]
    async fn plan_reports_changes_from_the_detailed_exit_code() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest_with_core(dir.path());
        let code = std::rc::Rc::new(std::cell::Cell::new(2));
        let c = code.clone();
        let fake = FakeCode::new(move |command| if command.program == "tofu" { c.get() } else { 0 });
        let secrets = Secrets::new(&fake, "backend");
        let tofu = Tofu::new(&fake, "tofu");
        let root = tofu
            .prepare(dir.path(), &m.core, &m.provision, &secrets, &step())
            .await
            .unwrap();

        assert!(root.plan(&step()).await.unwrap());
        code.set(0);
        assert!(!root.plan(&step()).await.unwrap());
        code.set(1);
        assert!(root.plan(&step()).await.is_err());
    }

    #[tokio::test]
    async fn hosts_parses_the_output() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest_with_core(dir.path());
        let fake = Fake::new(respond);
        let secrets = Secrets::new(&fake, "backend");
        let tofu = Tofu::new(&fake, "tofu");

        let hosts = tofu
            .prepare(dir.path(), &m.core, &m.provision, &secrets, &step())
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
        let tofu = Tofu::new(&fake, "tofu");
        let root = tofu
            .prepare(dir.path(), &m.core, &m.provision, &secrets, &step())
            .await
            .unwrap();

        root.show_json(&step()).await.unwrap();
        root.show_text(&step()).await.unwrap();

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
        let tofu = Tofu::new(&fake, "tofu");
        let root = tofu
            .prepare(dir.path(), &m.core, &m.provision, &secrets, &step())
            .await
            .unwrap();

        root.init(&step()).await.unwrap();
        root.plan(&step()).await.ok();
        root.show_json(&step()).await.unwrap();
        root.show_text(&step()).await.unwrap();
        root.apply(&step()).await.unwrap();
        root.hosts(&step()).await.unwrap();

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

    /// Like `Fake`, but answers with an exit code. Backend calls get a valid response.
    struct FakeCode(Box<dyn Fn(&Command) -> i32>);

    impl FakeCode {
        /// A fake that answers each command with the exit code `f` returns.
        ///
        /// Returns the fake.
        fn new(f: impl Fn(&Command) -> i32 + 'static) -> Self {
            Self(Box::new(f))
        }
    }

    #[allow(clippy::unused_async_trait_impl, reason = "a fake answers at once")]
    impl Executor for FakeCode {
        async fn exec(&self, command: &Command, _step: &Step) -> Result<Output> {
            let stdout = if command.program == "backend" {
                r#"{"value":"passphrase-0123456789"}"#.to_owned()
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
