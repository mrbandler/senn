//! The `senn` workflows on one herd: plan, apply (create, install, configure) and deploy.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::FutureExt;

use crate::deployer::Deployer;
use crate::error::{Error, Result};
use crate::event::{Event, Sink, Stage, Step, StepResult};
use crate::http::Http;
use crate::installer::Installer;
use crate::known_hosts::KnownHosts;
use crate::manifest::Manifest;
use crate::plan::PlanSummary;
use crate::runner::Runner;
use crate::schedule::{Outcome, Schedule};
use crate::secrets::Secrets;
use crate::tailnet::Tailnet;
use crate::tofu::{HostAddr, Tofu};

/// How long a fresh host may take to reboot and join the tailnet after its install.
const JOIN_TIMEOUT: Duration = Duration::from_secs(600);

/// How long a fresh server may take before it accepts the install key.
const KEY_TIMEOUT: Duration = Duration::from_secs(180);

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

    /// The `.known_hosts` of the herd.
    known_hosts: KnownHosts,

    /// How long to wait for a fresh server to accept the install key.
    key_timeout: Duration,

    /// How long to wait for a fresh host to join the tailnet.
    join_timeout: Duration,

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
            known_hosts: KnownHosts::new(path),
            manifest,
            key_timeout: KEY_TIMEOUT,
            join_timeout: JOIN_TIMEOUT,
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
    /// Reports the plan and returns the prepared root, the plan and whether there are changes:
    /// tofu said so by its exit code or the summary lists a change.
    async fn plan_step<'s>(&'s self, secrets: &'s Secrets<'s, R>) -> Result<(Tofu<'s, R>, PlanSummary, bool)> {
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
        self.sink.emit(&Event::Plan(summary.clone()));

        Ok((tofu, summary, changes))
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

    /// Brings every host to its declared state:
    ///
    /// 1. Plan the core root; if it changes anything and `confirm` returns `true`, apply
    ///    exactly that plan (Provision).
    /// 2. For every host the plan destroyed: remove its Tailscale devices and its `.known_hosts` key (Cleanup).
    /// 3. For every host at the same time: install it if it is not on the tailnet (once the
    ///    server accepts the install key, its old devices and its `.known_hosts` key are removed first), wait for it to
    ///    join, push its secrets and deploy it. A failed host stops only its own pipeline.
    ///
    /// # Errors
    ///
    /// [`Error::TailnetOAuthMissing`] if the plan creates or destroys a host and the herd has no
    /// `senn.herd.tailnet.oauth`, and [`Error::Aborted`] if `confirm` returns `false`, both
    /// before anything changes; the errors of the Plan and Provision steps and
    /// [`Error::CleanupFailed`], which stop the run; [`Error::UnknownHost`] if a host of
    /// the manifest has no address, before any pipeline starts; [`Error::HostsFailed`] if any
    /// host pipeline failed.
    pub async fn apply(&self, confirm: &dyn Fn() -> Result<bool>) -> Result<()> {
        let secrets = self.secrets();
        let (tofu, summary, changes) = self.plan_step(&secrets).await?;
        let destroyed: Vec<&str> = summary
            .hosts_before
            .iter()
            .map(String::as_str)
            .filter(|h| !self.manifest.hosts.contains_key(*h))
            .collect();
        // Without changes nothing is created, even if the plan doesn't list the hosts before.
        let created = changes
            && self
                .manifest
                .hosts
                .keys()
                .any(|h| !summary.hosts_before.contains(h));
        if created || !destroyed.is_empty() {
            // Their Install and Cleanup need the tailnet client: no OAuth client fails now,
            // before Provision changes anything.
            self.tailnet(&secrets)?;
        }
        if changes && !confirm()? {
            return Err(Error::Aborted);
        }

        let provision = changes.then(|| self.step(Stage::Provision, None));
        let cleanup: Vec<(&str, Step)> = destroyed
            .into_iter()
            .map(|h| (h, self.step(Stage::Cleanup, Some(h))))
            .collect();
        let configure = self.configure_steps(self.manifest.hosts.keys().map(String::as_str));
        let mut planned: Vec<Step> = provision.iter().cloned().collect();
        planned.extend(cleanup.iter().map(|(_, s)| s.clone()));
        planned.extend(configure.values().cloned());
        self.sink.emit(&Event::Planned(planned));

        let hosts = match provision {
            Some(step) => {
                self.sink
                    .step(
                        step,
                        async |s| {
                            tofu.apply(s).await?;
                            tofu.hosts(s).await
                        },
                        |_| summary.counts(),
                    )
                    .await?
            },
            // Nothing to provision: the addresses are part of the plan.
            None => tofu.hosts(&self.step(Stage::Plan, None)).await?,
        };
        for (host, step) in cleanup {
            self.sink
                .step(
                    step,
                    async |s| {
                        async {
                            let removed = self
                                .tailnet(&secrets)?
                                .remove(host, &self.names(), s)
                                .await?;
                            self.known_hosts
                                .remove(self.runner, &self.manifest.tools.ssh_keygen, host, s)
                                .await?;
                            Ok(removed)
                        }
                        .await
                        .map_err(|cause| Error::cleanup(host, cause))
                    },
                    |n| format!("{n} devices removed"),
                )
                .await?;
        }

        let installer = Installer::new(self.runner, &self.manifest, &secrets, &self.path, &self.known_hosts);
        let deployer = Deployer::new(self.runner, &self.manifest, &secrets, &self.path, &self.known_hosts);
        let mut schedule = Schedule::new();
        for (&name, step) in &configure {
            let addr = hosts
                .get(name)
                .ok_or_else(|| Error::UnknownHost(name.to_owned()))?;
            let pipeline = self.pipeline(name, addr, step.clone(), &secrets, &installer, &deployer);
            schedule.add(name.to_owned(), Vec::new(), pipeline.boxed_local());
        }

        self.finish(schedule.run().await, &configure)
    }

    /// Pushes secrets and deploys `host`, or every host at the same time. No OpenTofu.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownHost`], and [`Error::HostsFailed`] if any host failed.
    pub async fn deploy(&self, host: Option<&str>) -> Result<()> {
        let names: Vec<&str> = match host {
            Some(h) => vec![self.manifest.host(h).map(|_| h)?],
            None => self.manifest.hosts.keys().map(String::as_str).collect(),
        };
        let configure = self.configure_steps(names.into_iter());
        self.sink
            .emit(&Event::Planned(configure.values().cloned().collect()));

        let secrets = self.secrets();
        let deployer = Deployer::new(self.runner, &self.manifest, &secrets, &self.path, &self.known_hosts);
        let mut schedule = Schedule::new();
        for (&name, step) in &configure {
            let work = self.configure(name, step.clone(), &deployer);
            schedule.add(name.to_owned(), Vec::new(), work.boxed_local());
        }

        self.finish(schedule.run().await, &configure)
    }

    /// A Configure step for each of `hosts`.
    fn configure_steps<'h>(&self, hosts: impl Iterator<Item = &'h str>) -> BTreeMap<&'h str, Step> {
        hosts
            .map(|h| (h, self.step(Stage::Configure, Some(h))))
            .collect()
    }

    /// Install (only if the host is not on the tailnet), Join (only after an install), then
    /// Configure, for one host.
    async fn pipeline(
        &self,
        name: &str,
        addr: &HostAddr,
        configure: Step,
        secrets: &Secrets<'_, R>,
        installer: &Installer<'_, R>,
        deployer: &Deployer<'_, R>,
    ) -> Result<()> {
        let fresh = self
            .sink
            .step(
                self.step(Stage::Install, Some(name)),
                async |s| {
                    if installer.is_installed(name, s).await? {
                        return Ok(false);
                    }
                    // Built first: no OAuth client fails at once, not after the key wait.
                    let tailnet = self.tailnet(secrets)?;
                    let prepared = installer.prepare(name, s).await?;
                    installer
                        .wait_for_install_key(name, &prepared, &addr.ipv4, self.key_timeout, JOIN_INTERVAL, s)
                        .await?;
                    tailnet.remove(name, &self.names(), s).await?;
                    self.known_hosts
                        .remove(self.runner, &self.manifest.tools.ssh_keygen, name, s)
                        .await?;
                    installer.run(name, &prepared, &addr.ipv4, s).await?;
                    Ok(true)
                },
                |fresh| if *fresh { "installed" } else { "already installed" }.to_owned(),
            )
            .await
            .inspect_err(|_| self.skip(&configure, "install failed"))?;
        if fresh {
            self.sink
                .step(
                    self.step(Stage::Join, Some(name)),
                    async |s| {
                        installer
                            .wait_until_installed(name, self.join_timeout, JOIN_INTERVAL, s)
                            .await
                    },
                    |()| "on the tailnet".to_owned(),
                )
                .await
                .inspect_err(|_| self.skip(&configure, "join failed"))?;
        }

        self.configure(name, configure, deployer).await
    }

    /// Pushes the secrets of `name` and deploys it, as the step `step`.
    async fn configure(&self, name: &str, step: Step, deployer: &Deployer<'_, R>) -> Result<()> {
        self.sink
            .step(
                step,
                async |s| {
                    deployer.push_secrets(name, s).await?;
                    deployer.deploy(name, s).await
                },
                |()| "deployed".to_owned(),
            )
            .await
    }

    /// Reports skipped hosts as their Configure steps and turns the outcomes into the result
    /// of the run.
    fn finish(&self, outcomes: BTreeMap<String, Outcome>, configure: &BTreeMap<&str, Step>) -> Result<()> {
        let mut failed = Vec::new();
        for (host, outcome) in outcomes {
            if let (Outcome::Skipped { because }, Some(step)) = (&outcome, configure.get(host.as_str())) {
                self.skip(step, &format!("{because} failed"));
            }
            if outcome != Outcome::Done {
                failed.push(host);
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(Error::HostsFailed(failed))
        }
    }

    /// Reports `step` as skipped `because` of an earlier failure; it never started.
    fn skip(&self, step: &Step, because: &str) {
        self.sink.emit(&Event::StepFinished {
            step: step.clone(),
            result: StepResult::Skipped(because.to_owned()),
            duration: Duration::ZERO,
        });
    }

    /// The names of the herd's hosts.
    fn names(&self) -> Vec<&str> {
        self.manifest.hosts.keys().map(String::as_str).collect()
    }

    /// The tailnet client; only installs and destroys need it. Building it makes no request.
    fn tailnet<'s>(&'s self, secrets: &'s Secrets<'s, R>) -> Result<Tailnet<'s, R>> {
        Tailnet::new(
            Http::new(self.runner, &self.manifest.tools.curl),
            secrets,
            &self.manifest.tailnet,
        )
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

    /// An answer of [`Fake`]: `Some(stdout)` for exit code 0, `None` for exit code 1.
    type Answer = Option<String>;

    /// Builders for the fake world of these tests.
    struct World;

    impl World {
        /// A fake world: "nix" builds `manifest`; a host joins the tailnet once installed;
        /// the plan has changes. `over` can replace any answer.
        fn fake(dir: &Path, manifest: &str, over: impl Fn(&Cmd) -> Option<Answer> + 'static) -> Fake {
            let core = dir.join("core.json");
            std::fs::write(&core, "{}").unwrap();
            let file = dir.join("manifest.json");
            let json = manifest.replace("/tmp/main.tf.json", &core.display().to_string().replace('\\', "\\\\"));
            std::fs::write(&file, json).unwrap();
            let file = file.display().to_string();
            let installed = std::rc::Rc::new(std::cell::Cell::new(false));

            Fake::new(move |cmd| {
                if let Some(answer) = over(cmd) {
                    return answer;
                }
                match (cmd.program.as_str(), cmd.args.first().map(String::as_str)) {
                    ("nix", _) => Some(file.clone()),
                    ("backend", _) => Some(r#"{"value":"v-0123456789abcdef"}"#.to_owned()),
                    ("tofu", Some("show")) if cmd.args.contains(&"-json".to_owned()) => {
                        Some(include_str!("../tests/data/plan.json").to_owned())
                    },
                    ("tofu", Some("show")) => Some("Plan: 1 to add".to_owned()),
                    ("tofu", Some("output")) => Some(
                        r#"{"cloud-a":{"ipv4":"1.2.3.4","ipv6":"2a01::1"},"cloud-b":{"ipv4":"1.2.3.5","ipv6":"2a01::2"}}"#
                            .to_owned(),
                    ),
                    // A fresh server accepts the install key.
                    ("ssh", _) if cmd.args.contains(&"IdentitiesOnly=yes".to_owned()) => Some(String::new()),
                    // The probe answers only after nixos-anywhere ran.
                    ("ssh", _) if cmd.args.last().is_some_and(|a| a == "true") => installed.get().then(String::new),
                    ("nixos-anywhere", _) => {
                        installed.set(true);
                        Some(String::new())
                    },
                    ("curl", _) => Some(Self::tailscale(cmd.stdin.as_deref().unwrap_or_default())),
                    ("tofu" | "deploy" | "ssh" | "ssh-keygen", _) => Some(String::new()),
                    _ => None,
                }
            })
        }

        /// The Tailscale API for the curl config `config`: a token, a device list with
        /// `cloud-a` and `cloud-c`, and deletes that succeed.
        fn tailscale(config: &str) -> String {
            if config.contains("/oauth/token") {
                "{\"access_token\":\"tok\"}\n200".to_owned()
            } else if config.contains("request = \"GET\"") {
                r#"{"devices":[
                  {"nodeId":"n1","name":"cloud-a.tail1234.ts.net","tags":["tag:server"]},
                  {"nodeId":"n3","name":"cloud-c.tail1234.ts.net","tags":["tag:server"]}
                ]}
200"#
                    .to_owned()
            } else {
                "\n200".to_owned()
            }
        }

        /// An override for [`World::fake`]: the plan has no changes.
        fn unchanged(cmd: &Cmd) -> Option<Answer> {
            match (cmd.program.as_str(), cmd.args.first().map(String::as_str)) {
                ("tofu", Some("show")) if cmd.args.contains(&"-json".to_owned()) => {
                    Some(Some(r#"{"format_version":"1.2"}"#.to_owned()))
                },
                ("tofu", Some("show")) => Some(Some("No changes.".to_owned())),
                _ => None,
            }
        }

        /// The manifest of [`SAMPLE`] with two hosts without secrets.
        fn two_hosts() -> String {
            SAMPLE.replace(
                r#""hosts": { "cloud-a": { "secrets": { "tailscale-authkey": "op://v/ts/key" } } }"#,
                r#""hosts": { "cloud-a": { "secrets": {} }, "cloud-b": { "secrets": {} } }"#,
            )
        }

        /// `manifest` without `senn.herd.tailnet.oauth`.
        fn without_oauth(manifest: &str) -> String {
            let manifest = manifest.replace(
                r#", "oauth": { "clientId": "op://v/ts-admin/id", "clientSecret": "op://v/ts-admin/secret" }"#,
                "",
            );
            assert!(!manifest.contains("oauth"));
            manifest
        }

        /// How the step `label` ended.
        fn finished(recorder: &Recorder, label: &str) -> StepResult {
            recorder
                .events()
                .into_iter()
                .find_map(|e| match e {
                    Event::StepFinished { step, result, .. } if step.label() == label => Some(result),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{label} never finished"))
        }

        /// The commands `fake` ran, in order, without secret reads.
        fn steps(fake: &Fake) -> Vec<String> {
            fake.calls()
                .into_iter()
                .filter(|c| c.program != "backend")
                .map(|c| match c.program.as_str() {
                    "tofu" => format!("tofu {}", c.args[0]),
                    "ssh" if c.args.contains(&"IdentitiesOnly=yes".to_owned()) => "key check".to_owned(),
                    "ssh" if c.args.last().is_some_and(|a| a == "true") => "probe".to_owned(),
                    "curl"
                        if c.stdin
                            .as_deref()
                            .is_some_and(|i| i.contains("request = \"DELETE\"")) =>
                    {
                        "delete device".to_owned()
                    },
                    "ssh" => "push".to_owned(),
                    other => other.to_owned(),
                })
                .collect()
        }
    }

    #[tokio::test]
    async fn a_failing_host_does_not_stop_the_others() {
        let dir = tempfile::tempdir().unwrap();
        // cloud-b's deploy fails.
        let fake = World::fake(dir.path(), &World::two_hosts(), |cmd| {
            (cmd.program == "deploy" && cmd.args[0].ends_with("#cloud-b")).then_some(None)
        });
        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await;

        assert!(
            matches!(&result, Err(Error::HostsFailed(h)) if h == &["cloud-b".to_owned()]),
            "{result:?}"
        );
        let deploys: Vec<_> = fake
            .calls()
            .into_iter()
            .filter(|c| c.program == "deploy")
            .map(|c| c.args[0].clone())
            .collect();
        assert_eq!(deploys.len(), 2, "both hosts deployed: {deploys:?}");
    }

    #[tokio::test]
    async fn the_plan_announces_the_coming_steps() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), &World::two_hosts(), |_| None);
        let recorder = Recorder::default();

        Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        let planned = recorder.events().into_iter().find_map(|e| match e {
            Event::Planned(steps) => Some(steps.into_iter().map(|s| s.label()).collect::<Vec<_>>()),
            _ => None,
        });
        assert_eq!(
            planned.unwrap(),
            ["provision", "cleanup cloud-c", "configure cloud-a", "configure cloud-b"]
        );
    }

    #[tokio::test]
    async fn apply_runs_create_install_configure_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |_| None);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        assert_eq!(
            World::steps(&fake),
            [
                "nix",
                "tofu init",
                "tofu plan",
                "tofu show",
                "tofu show",
                "tofu apply",
                "tofu output",
                "curl",
                "curl",
                "delete device",
                "probe",
                "key check",
                "curl",
                "curl",
                "delete device",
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
        let fake = World::fake(dir.path(), SAMPLE, |_| None);

        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(false))
            .await;

        assert!(matches!(result, Err(Error::Aborted)), "{result:?}");
        assert_eq!(
            World::steps(&fake),
            ["nix", "tofu init", "tofu plan", "tofu show", "tofu show"]
        );
    }

    #[tokio::test]
    async fn no_changes_skips_confirmation_and_apply() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, World::unchanged);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await
            .unwrap();

        assert!(!World::steps(&fake).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn plan_reports_the_plan_even_when_empty() {
        for (changes, expected) in [(true, true), (false, false)] {
            let dir = tempfile::tempdir().unwrap();
            let fake = World::fake(
                dir.path(),
                SAMPLE,
                move |cmd| if changes { None } else { World::unchanged(cmd) },
            );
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
        let fake = World::fake(dir.path(), SAMPLE, |_| None);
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
        let fake = ExitTwo(World::fake(dir.path(), SAMPLE, World::unchanged));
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
        assert!(World::steps(&fake.0).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn deploy_one_host_pushes_only_its_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, World::unchanged);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .deploy(Some("cloud-a"))
            .await
            .unwrap();

        assert_eq!(World::steps(&fake), ["nix", "push", "deploy"]);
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
        let fake = World::fake(dir.path(), SAMPLE, |_| None);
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
                "cleanup cloud-c",
                "install cloud-a",
                "join cloud-a",
                "configure cloud-a"
            ]
        );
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
        let fake = World::fake(dir.path(), SAMPLE, |cmd| {
            (cmd.program == "ssh" && cmd.args.contains(&"IdentitiesOnly=yes".to_owned())).then_some(None)
        });
        let recorder = Recorder::default();
        let mut herd = Herd::load(&fake, &recorder, dir.path()).await.unwrap();
        herd.key_timeout = Duration::ZERO;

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
        let manifest = SAMPLE.replace(
            r#", "oauth": { "clientId": "op://v/ts-admin/id", "clientSecret": "op://v/ts-admin/secret" }"#,
            "",
        );
        let fake = World::fake(dir.path(), &manifest, World::unchanged);
        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await;

        assert!(matches!(result, Err(Error::HostsFailed(_))), "{result:?}");
        assert!(!World::steps(&fake).contains(&"key check".to_owned()));
        assert_eq!(
            World::finished(&recorder, "install cloud-a"),
            StepResult::failed(&Error::TailnetOAuthMissing)
        );
    }

    #[tokio::test]
    async fn without_oauth_a_destroy_fails_before_anything_changes() {
        let dir = tempfile::tempdir().unwrap();
        // The plan destroys cloud-c.
        let fake = World::fake(dir.path(), &World::without_oauth(SAMPLE), |_| None);

        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await;

        assert!(matches!(result, Err(Error::TailnetOAuthMissing)), "{result:?}");
        assert!(!World::steps(&fake).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn without_oauth_a_new_host_fails_before_anything_changes() {
        let dir = tempfile::tempdir().unwrap();
        // The plan creates cloud-b and destroys nothing.
        let plan = r#"{"format_version":"1.2",
          "resource_changes":[{"address":"hcloud_server.cloud-b","type":"hcloud_server",
            "change":{"actions":["create"],"after":{}}}],
          "output_changes":{"hosts":{"before":{"cloud-a":{}}}}}"#;
        let fake = World::fake(dir.path(), &World::without_oauth(&World::two_hosts()), move |cmd| {
            (cmd.program == "tofu" && cmd.args.contains(&"-json".to_owned())).then(|| Some(plan.to_owned()))
        });

        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await;

        assert!(matches!(result, Err(Error::TailnetOAuthMissing)), "{result:?}");
        assert!(!World::steps(&fake).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn a_failed_install_skips_the_configure_step() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |cmd| {
            (cmd.program == "nixos-anywhere").then_some(None)
        });
        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await;

        assert!(matches!(result, Err(Error::HostsFailed(_))), "{result:?}");
        assert_eq!(
            World::finished(&recorder, "configure cloud-a"),
            StepResult::Skipped("install failed".to_owned())
        );
    }

    #[tokio::test]
    async fn a_failed_join_skips_the_configure_step() {
        let dir = tempfile::tempdir().unwrap();
        // The host never answers over the tailnet.
        let fake = World::fake(dir.path(), SAMPLE, |cmd| {
            let probe =
                cmd.args.last().is_some_and(|a| a == "true") && !cmd.args.contains(&"IdentitiesOnly=yes".to_owned());
            (cmd.program == "ssh" && probe).then_some(None)
        });
        let recorder = Recorder::default();
        let mut herd = Herd::load(&fake, &recorder, dir.path()).await.unwrap();
        herd.join_timeout = Duration::ZERO;

        let result = herd.apply(&|| Ok(true)).await;

        assert!(matches!(result, Err(Error::HostsFailed(_))), "{result:?}");
        assert_eq!(
            World::finished(&recorder, "configure cloud-a"),
            StepResult::Skipped("join failed".to_owned())
        );
    }

    #[tokio::test]
    async fn a_destroyed_host_loses_its_device_in_a_cleanup_step() {
        let dir = tempfile::tempdir().unwrap();
        // The plan's hosts_before has cloud-a and cloud-c; the manifest only cloud-a.
        let fake = World::fake(dir.path(), SAMPLE, |_| None);
        let recorder = Recorder::default();

        Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        let cleanup = recorder.events().into_iter().find_map(|e| match e {
            Event::StepStarted(s) if s.label() == "cleanup cloud-c" => Some(s),
            _ => None,
        });
        let cleanup = cleanup.expect("a cleanup step for cloud-c");
        let planned = recorder.events().into_iter().find_map(|e| match e {
            Event::Planned(steps) => Some(steps),
            _ => None,
        });
        assert!(
            planned.unwrap().contains(&cleanup),
            "announced with the ID it runs under"
        );
        let deletes: Vec<Step> = fake
            .calls()
            .into_iter()
            .zip(fake.steps())
            .filter(|(c, _)| {
                c.stdin
                    .as_deref()
                    .is_some_and(|i| i.contains("request = \"DELETE\""))
            })
            .map(|(_, s)| s)
            .collect();
        assert!(deletes.contains(&cleanup), "{deletes:?}");
    }

    #[tokio::test]
    async fn a_failed_cleanup_stops_before_the_host_pipelines() {
        let dir = tempfile::tempdir().unwrap();
        // Listing devices fails during the cleanup; the install never lists them first.
        let fake = World::fake(dir.path(), SAMPLE, |cmd| {
            (cmd.program == "curl"
                && cmd
                    .stdin
                    .as_deref()
                    .is_some_and(|i| i.contains("request = \"GET\"")))
            .then(|| Some("\n403".to_owned()))
        });

        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await;

        assert!(
            matches!(&result, Err(Error::CleanupFailed { cause, .. }) if matches!(**cause, Error::TailnetScope)),
            "{result:?}"
        );
        assert!(!World::steps(&fake).contains(&"nixos-anywhere".to_owned()));
        let StepResult::Failed { message, help } = World::finished(&recorder, "cleanup cloud-c") else {
            panic!("the cleanup did not fail");
        };
        assert!(message.contains("may not remove devices"), "{message}");
        let help = help.unwrap();
        assert!(help.contains("devices:core"), "{help}");
        assert!(help.contains("Tailscale admin console"), "{help}");
        assert!(help.contains("`ssh-keygen -R cloud-c -f .known_hosts`"), "{help}");
    }

    #[tokio::test]
    async fn without_oauth_a_run_that_installs_and_destroys_nothing_works() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = SAMPLE.replace(
            r#", "oauth": { "clientId": "op://v/ts-admin/id", "clientSecret": "op://v/ts-admin/secret" }"#,
            "",
        );
        assert!(!manifest.contains("oauth"));
        // No changes, so no hosts before the plan; the host is already on the tailnet.
        let fake = World::fake(dir.path(), &manifest, |cmd| {
            World::unchanged(cmd).or_else(|| (cmd.program == "ssh").then(|| Some(String::new())))
        });

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await
            .unwrap();

        assert!(!fake.programs().contains(&"curl".to_owned()));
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
