//! The `senn` workflows on one herd: plan, apply (create, install, configure) and deploy.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::deployer::Deployer;
use crate::error::{Error, Result};
use crate::event::{Event, Sink, Stage, Step};
use crate::installer::Installer;
use crate::manifest::Manifest;
use crate::plan::PlanSummary;
use crate::runner::Runner;
use crate::secrets::Secrets;
use crate::tofu::Tofu;

/// How long a fresh host may take to reboot and join the tailnet after its install.
const JOIN_TIMEOUT: Duration = Duration::from_secs(600);

/// How often to probe a fresh host while waiting for it.
const JOIN_INTERVAL: Duration = Duration::from_secs(10);

/// One herd: its repository and its manifest.
pub struct Herd<'a, R: Runner> {
    runner: &'a R,

    /// Where the steps are reported.
    sink: &'a dyn Sink,

    /// The herd repository, the root of its flake.
    path: PathBuf,

    manifest: Manifest,

    /// The ID of the next step.
    next: Cell<u64>,
}

impl<'a, R: Runner> Herd<'a, R> {
    /// Loads the herd at `path` by building its manifest with Nix, as the evaluate step.
    ///
    /// # Errors
    ///
    /// The errors of [`Manifest::load`].
    pub async fn load(runner: &'a R, sink: &'a dyn Sink, path: &Path) -> Result<Self> {
        let evaluate = Step::new(0, Stage::Evaluate, None);
        let manifest = sink
            .step(
                evaluate,
                async |s| Manifest::load(runner, path, s).await,
                |m| format!("herd {}", m.herd),
            )
            .await?;

        Ok(Self {
            runner,
            sink,
            path: path.to_owned(),
            manifest,
            next: Cell::new(1),
        })
    }

    /// A new step with the next ID.
    fn step(&self, stage: Stage, host: Option<&str>) -> Step {
        let id = self.next.get();
        self.next.set(id + 1);
        Step::new(id, stage, host)
    }

    /// Prepares the core root, initializes it, plans it and reads the plan, as the plan step.
    /// Reports the plan and returns the prepared root with it and whether there are changes:
    /// tofu said so by its exit code or the summary lists a change.
    async fn plan_step<'s>(&'s self, secrets: &'s Secrets<'s, R>) -> Result<(Tofu<'s, R>, bool)> {
        let (tofu, summary, changes) = self
            .sink
            .step(
                self.step(Stage::Plan, None),
                async |s| {
                    let tofu = Tofu::prepare(self.runner, &self.manifest, secrets, &self.path, s).await?;
                    tofu.init(s).await?;
                    let exit_changes = tofu.plan(s).await?;
                    let summary = PlanSummary::parse(&tofu.show_json(s).await?, &tofu.show_text(s).await?)?;
                    let changes = exit_changes || summary.has_changes();
                    Ok((tofu, summary, changes))
                },
                |(_, summary, _)| summary.counts(),
            )
            .await?;
        self.sink.emit(&Event::Plan(summary));

        Ok((tofu, changes))
    }

    /// Shows what would change in the core root, without changing anything.
    ///
    /// # Errors
    ///
    /// The errors of [`Tofu::prepare`], [`Tofu::init`] and [`Tofu::plan`].
    pub async fn plan(&self) -> Result<()> {
        let secrets = self.secrets();

        self.plan_step(&secrets).await.map(drop)
    }

    /// Brings every host to its declared state, in three stages:
    ///
    /// 1. Create: plan the core root and, if there are changes and `confirm` returns
    ///    `true`, apply exactly that plan.
    /// 2. Install: install every host that is not on the tailnet yet, and wait until it is.
    /// 3. Configure: push the secrets of every host, then deploy all hosts.
    ///
    /// Each stage is reported as a step.
    ///
    /// # Errors
    ///
    /// [`Error::Aborted`] if `confirm` returns `false`, before anything changes. Otherwise
    /// the errors of the stages; a failed stage stops the ones after it.
    pub async fn apply(&self, confirm: &dyn Fn() -> Result<bool>) -> Result<()> {
        let secrets = self.secrets();
        let (tofu, changes) = self.plan_step(&secrets).await?;
        if changes && !confirm()? {
            return Err(Error::Aborted);
        }
        let hosts = self
            .sink
            .step(
                self.step(Stage::Provision, None),
                async |s| {
                    if changes {
                        tofu.apply(s).await?;
                    }
                    tofu.hosts(s).await
                },
                |hosts| format!("{} hosts", hosts.len()),
            )
            .await?;

        let installer = Installer::new(self.runner, &self.manifest, &secrets, &self.path);
        for (name, addr) in &hosts {
            let fresh = self
                .sink
                .step(
                    self.step(Stage::Install, Some(name)),
                    async |s| {
                        if installer.is_installed(name, s).await? {
                            return Ok(false);
                        }
                        installer.install(name, &addr.ipv4, s).await?;
                        Ok(true)
                    },
                    |fresh| if *fresh { "installed" } else { "already installed" }.to_owned(),
                )
                .await?;
            if fresh {
                self.sink
                    .step(
                        self.step(Stage::Join, Some(name)),
                        async |s| {
                            installer
                                .wait_until_installed(name, JOIN_TIMEOUT, JOIN_INTERVAL, s)
                                .await
                        },
                        |()| "on the tailnet".to_owned(),
                    )
                    .await?;
            }
        }

        let deployer = Deployer::new(self.runner, &self.manifest, &secrets, &self.path);
        self.sink
            .step(
                self.step(Stage::Configure, None),
                async |s| {
                    for name in hosts.keys() {
                        deployer.push_secrets(name, s).await?;
                    }
                    deployer.deploy(None, s).await
                },
                |()| "deployed".to_owned(),
            )
            .await
    }

    /// Pushes secrets and deploys `host`, or all hosts if `host` is `None`. No OpenTofu.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownHost`], and the errors of [`Deployer::push_secrets`] and
    /// [`Deployer::deploy`].
    pub async fn deploy(&self, host: Option<&str>) -> Result<()> {
        let secrets = self.secrets();
        let deployer = Deployer::new(self.runner, &self.manifest, &secrets, &self.path);

        let names: Vec<&str> =
            host.map_or_else(|| self.manifest.hosts.keys().map(String::as_str).collect(), |h| vec![h]);
        self.sink
            .step(
                self.step(Stage::Configure, host),
                async |s| {
                    for name in names {
                        deployer.push_secrets(name, s).await?;
                    }
                    deployer.deploy(host, s).await
                },
                |()| "deployed".to_owned(),
            )
            .await
    }

    fn secrets(&self) -> Secrets<'_, R> {
        Secrets::new(self.runner, &self.manifest.tools.backend)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::recorder::Recorder;
    use crate::manifest::tests::SAMPLE;
    use crate::runner::fake::Fake;
    use crate::runner::{Cmd, Output};

    /// A fake world: "nix" builds the manifest; the host joins the tailnet once installed.
    /// The plan has changes if `changes` is set.
    fn world(dir: &Path, changes: bool) -> Fake {
        let core = dir.join("core.json");
        std::fs::write(&core, "{}").unwrap();
        let manifest = dir.join("manifest.json");
        let json = SAMPLE.replace("/tmp/main.tf.json", &core.display().to_string().replace('\\', "\\\\"));
        std::fs::write(&manifest, json).unwrap();
        let manifest = manifest.display().to_string();
        let installed = std::rc::Rc::new(std::cell::Cell::new(false));

        Fake::new(
            move |cmd| match (cmd.program.as_str(), cmd.args.first().map(String::as_str)) {
                ("nix", _) => Some(manifest.clone()),
                ("backend", _) => Some(r#"{"value":"v-0123456789abcdef"}"#.to_owned()),
                ("tofu", Some("show")) if cmd.args.contains(&"-json".to_owned()) => Some(if changes {
                    include_str!("../tests/data/plan.json").to_owned()
                } else {
                    r#"{"format_version":"1.2"}"#.to_owned()
                }),
                ("tofu", Some("show")) => Some(if changes { "Plan: 1 to add" } else { "No changes." }.to_owned()),
                ("tofu", Some("output")) => Some(r#"{"cloud-a":{"ipv4":"1.2.3.4","ipv6":"2a01::1"}}"#.to_owned()),
                // The probe answers only after nixos-anywhere ran.
                ("ssh", _) if cmd.args.last().is_some_and(|a| a == "true") => installed.get().then(String::new),
                ("nixos-anywhere", _) => {
                    installed.set(true);
                    Some(String::new())
                },
                ("tofu" | "deploy" | "ssh", _) => Some(String::new()),
                _ => None,
            },
        )
    }

    fn steps(fake: &Fake) -> Vec<String> {
        fake.calls()
            .into_iter()
            .filter(|c| c.program != "backend")
            .map(|c| match c.program.as_str() {
                "tofu" => format!("tofu {}", c.args[0]),
                "ssh" if c.args.last().is_some_and(|a| a == "true") => "probe".to_owned(),
                "ssh" => "push".to_owned(),
                other => other.to_owned(),
            })
            .collect()
    }

    #[tokio::test]
    async fn apply_runs_create_install_configure_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let fake = world(dir.path(), true);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        assert_eq!(
            steps(&fake),
            [
                "nix",
                "tofu init",
                "tofu plan",
                "tofu show",
                "tofu show",
                "tofu apply",
                "tofu output",
                "probe",
                "nixos-anywhere",
                "probe",
                "push",
                "deploy"
            ]
        );
    }

    #[tokio::test]
    async fn declining_the_plan_aborts_before_anything_changes() {
        let dir = tempfile::tempdir().unwrap();
        let fake = world(dir.path(), true);

        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(false))
            .await;

        assert!(matches!(result, Err(Error::Aborted)), "{result:?}");
        assert_eq!(
            steps(&fake),
            ["nix", "tofu init", "tofu plan", "tofu show", "tofu show"]
        );
    }

    #[tokio::test]
    async fn no_changes_skips_confirmation_and_apply() {
        let dir = tempfile::tempdir().unwrap();
        let fake = world(dir.path(), false);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await
            .unwrap();

        assert!(!steps(&fake).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn plan_reports_the_plan_even_when_empty() {
        for (changes, expected) in [(true, true), (false, false)] {
            let dir = tempfile::tempdir().unwrap();
            let fake = world(dir.path(), changes);
            let recorder = Recorder::default();

            Herd::load(&fake, &recorder, dir.path())
                .await
                .unwrap()
                .plan()
                .await
                .unwrap();

            let plans: Vec<_> = recorder
                .events()
                .into_iter()
                .filter_map(|e| match e {
                    Event::Plan(p) => Some(p.has_changes()),
                    _ => None,
                })
                .collect();
            assert_eq!(plans, [expected]);
        }
    }

    #[tokio::test]
    async fn apply_reports_the_plan_before_asking_for_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let fake = world(dir.path(), true);
        let recorder = Recorder::default();

        Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| {
                assert!(
                    recorder
                        .events()
                        .iter()
                        .any(|e| matches!(e, Event::Plan(_)))
                );
                Ok(true)
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_exit_code_of_changes_is_enough_to_ask_and_apply() {
        let dir = tempfile::tempdir().unwrap();
        let fake = ExitTwo(world(dir.path(), false));
        let asked = std::cell::Cell::new(false);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| {
                asked.set(true);
                Ok(true)
            })
            .await
            .unwrap();

        assert!(asked.get());
        assert!(steps(&fake.0).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn deploy_one_host_pushes_only_its_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let fake = world(dir.path(), false);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .deploy(Some("cloud-a"))
            .await
            .unwrap();

        assert_eq!(steps(&fake), ["nix", "push", "deploy"]);
        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .deploy(Some("nope"))
            .await;
        assert!(matches!(result, Err(Error::UnknownHost(_))), "{result:?}");
    }

    #[tokio::test]
    async fn apply_reports_each_stage_as_a_step() {
        let dir = tempfile::tempdir().unwrap();
        let fake = world(dir.path(), true);
        let recorder = Recorder::default();

        Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        let started: Vec<String> = recorder
            .events()
            .into_iter()
            .filter_map(|e| match e {
                Event::StepStarted(s) => Some(s.label()),
                _ => None,
            })
            .collect();
        assert_eq!(
            started,
            [
                "evaluate",
                "plan",
                "provision",
                "install cloud-a",
                "join cloud-a",
                "configure"
            ]
        );
    }

    /// Makes `tofu plan` exit 2 (changes); everything else as the inner fake.
    struct ExitTwo(Fake);

    #[allow(clippy::unused_async_trait_impl, reason = "a fake answers at once")]
    impl Runner for ExitTwo {
        async fn exec(&self, cmd: &Cmd, step: &Step) -> Result<Output> {
            let mut out = self.0.exec(cmd, step).await?;
            if cmd.program == "tofu" && cmd.args.first().is_some_and(|a| a == "plan") {
                out.code = Some(2);
            }
            Ok(out)
        }
    }
}
