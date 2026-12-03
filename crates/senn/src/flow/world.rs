//! The fake world of the flow tests.

use std::path::Path;
use std::rc::Rc;

use crate::event::Event;
use crate::event::recorder::Recorder;
use crate::event::step::Outcome;
use crate::executor::Command;
use crate::executor::fake::Fake;
use crate::manifest::tests::SAMPLE;
use crate::tools::http::Method;
use crate::tools::http::fake::Request;
use crate::tools::ssh::fake::Call;
use crate::tools::tailnet::fake::Api;

/// An answer of [`Fake`]: `Some(stdout)` for exit code 0, `None` for exit code 1.
pub type Answer = Option<String>;

/// Builders for the fake world of these tests.
pub struct World;

impl World {
    /// A fake world: "nix" builds `manifest`; a host joins the tailnet once installed;
    /// the plan has changes. `over` can replace any answer.
    pub fn fake(dir: &Path, manifest: &str, over: impl Fn(&Command) -> Option<Answer> + 'static) -> Fake {
        let core = dir.join("core.json");
        std::fs::write(&core, "{}").unwrap();

        let file = dir.join("manifest.json");
        let json = manifest.replace("/tmp/main.tf.json", &core.display().to_string().replace('\\', "\\\\"));
        std::fs::write(&file, json).unwrap();

        let file = file.display().to_string();
        let installed = Rc::new(std::cell::Cell::new(false));
        let api = Api::default();

        Fake::new(move |command| {
            if let Some(answer) = over(command) {
                return answer;
            }

            match (command.program.as_str(), command.args.first().map(String::as_str)) {
                ("nix", _) => Some(file.clone()),
                ("backend", _) => Some(r#"{"value":"v-0123456789abcdef"}"#.to_owned()),
                ("tofu", Some("show")) if command.args.contains(&"-json".to_owned()) => {
                    Some(include_str!("../../tests/data/plan.json").to_owned())
                },
                ("tofu", Some("show")) => Some("Plan: 1 to add".to_owned()),
                ("tofu", Some("output")) => Some(
                    r#"{"cloud-a":{"ipv4":"1.2.3.4","ipv6":"2a01::1"},"cloud-b":{"ipv4":"1.2.3.5","ipv6":"2a01::2"}}"#
                        .to_owned(),
                ),
                // A fresh server accepts the install key.
                ("ssh", _) if matches!(Call::of(command), Some(Call::Probe { fresh: true, .. })) => Some(String::new()),
                // The probe answers only after nixos-anywhere ran.
                ("ssh", _) if matches!(Call::of(command), Some(Call::Probe { .. })) => {
                    installed.get().then(String::new)
                },
                ("nixos-anywhere", _) => {
                    installed.set(true);
                    Some(String::new())
                },
                ("curl", _) => Request::of(command).and_then(|request| api.answer(&request)),
                ("tofu" | "deploy" | "ssh" | "ssh-keygen", _) => Some(String::new()),
                _ => None,
            }
        })
    }

    /// An override for [`World::fake`]: the plan has no changes.
    pub fn unchanged(command: &Command) -> Option<Answer> {
        match (command.program.as_str(), command.args.first().map(String::as_str)) {
            ("tofu", Some("show")) if command.args.contains(&"-json".to_owned()) => {
                Some(Some(r#"{"format_version":"1.2"}"#.to_owned()))
            },
            ("tofu", Some("show")) => Some(Some("No changes.".to_owned())),
            _ => None,
        }
    }

    /// An override for [`World::fake`]: every host is installed and answers the tailnet probe.
    pub fn installed(command: &Command) -> Option<Answer> {
        let probe = matches!(Call::of(command), Some(Call::Probe { fresh: false, .. }));

        probe.then(|| Some(String::new()))
    }

    /// The manifest of [`SAMPLE`] with two hosts without secrets.
    pub fn two_hosts() -> String {
        SAMPLE.replace(
            r#""hosts": { "cloud-a": { "secrets": { "api-token": "op://v/api/token" } } }"#,
            r#""hosts": { "cloud-a": { "secrets": {} }, "cloud-b": { "secrets": {} } }"#,
        )
    }

    /// `manifest` without `senn.herd.tailnet.oauth`.
    pub fn without_oauth(manifest: &str) -> String {
        let manifest = manifest.replace(
            r#""tailnet": { "oauth": { "clientId": "op://v/ts-admin/id", "clientSecret": "op://v/ts-admin/secret" } }"#,
            r#""tailnet": {}"#,
        );
        assert!(!manifest.contains("oauth"));
        manifest
    }

    /// How the step `label` ended.
    pub fn finished(recorder: &Recorder, label: &str) -> Outcome {
        recorder
            .events()
            .into_iter()
            .find_map(|e| match e {
                Event::Finished { step, outcome, .. } if step.label() == label => Some(outcome),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label} never finished"))
    }

    /// The commands `fake` ran, in order, without secret reads.
    pub fn steps(fake: &Fake) -> Vec<String> {
        fake.calls()
            .iter()
            .filter(|c| c.program != "backend")
            .map(Self::label)
            .collect()
    }

    /// The name of what `command` does in the lists of [`World::steps`].
    fn label(command: &Command) -> String {
        if let Some(call) = Call::of(command) {
            return match call {
                Call::Probe { fresh: true, .. } => "key check",
                Call::Probe { fresh: false, .. } => "probe",
                Call::Run { .. } => "push",
                Call::Forget { .. } => "ssh-keygen",
            }
            .to_owned();
        }

        match Request::of(command) {
            Some(request) if request.method == Method::Delete => "delete device".to_owned(),
            Some(request) if Api::creates_key(&request) => "create key".to_owned(),
            _ if command.program == "tofu" => format!("tofu {}", command.args[0]),
            _ => command.program.clone(),
        }
    }
}
