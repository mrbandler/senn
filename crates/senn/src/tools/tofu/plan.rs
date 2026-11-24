//! A short summary of an OpenTofu plan, from `tofu show -json` and `tofu show -no-color`.

mod change;
mod json;

pub use change::{Action, Change};

use super::HOSTS;
use crate::error::Result;
use crate::manifest::Manifest;

/// The plan, short: changed resources, and the hosts that existed before it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Summary {
    /// Changed resources, in plan order. No-ops and reads are left out.
    pub changes: Vec<Change>,

    /// The hosts in the `hosts` output before the plan. Hosts the herd no longer has were
    /// destroyed by this plan.
    pub hosts_before: Vec<String>,

    /// The full plan text, for `--diff`.
    pub text: String,
}

impl Summary {
    /// Reads the summary from the JSON and the text form of the same plan.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Json`] if `json` is not a plan in the JSON format of `tofu show`.
    pub fn parse(json: &str, text: &str) -> Result<Self> {
        let plan: json::Plan = serde_json::from_str(json)?;
        let changes = plan
            .resource_changes
            .iter()
            .filter_map(|rc| Change::parse(rc, text))
            .collect();
        let hosts_before = plan
            .output_changes
            .get(HOSTS)
            .and_then(|o| o.before.as_ref())
            .and_then(serde_json::Value::as_object)
            .map(|hosts| hosts.keys().cloned().collect())
            .unwrap_or_default();

        Ok(Self {
            changes,
            hosts_before,
            text: text.to_owned(),
        })
    }

    /// The plan as text: one line per change, with the diff block of updates; with `diff`, the
    /// complete plan after them, even if no resource changes. Empty for an empty plan without
    /// `diff`.
    #[must_use]
    pub fn render(&self, diff: bool) -> String {
        use std::fmt::Write as _;

        let mut result = String::new();

        for change in &self.changes {
            let _ = writeln!(result, "  {change}");
            if let Some(diff) = &change.diff {
                let _ = writeln!(result, "{diff}");
            }
        }

        if diff {
            result.push_str(self.text.trim_end());
            result.push('\n');
        }

        result
    }

    /// Whether the plan changes anything.
    #[must_use]
    pub const fn has_changes(&self) -> bool {
        !self.changes.is_empty()
    }

    /// The hosts in the state that `manifest` no longer has: the plan destroys them.
    #[must_use]
    pub fn destroys(&self, manifest: &Manifest) -> Vec<String> {
        self.hosts_before
            .iter()
            .filter(|h| !manifest.hosts.contains_key(*h))
            .cloned()
            .collect()
    }

    /// `"2 to add, 1 to change, 2 to destroy"`, counted like OpenTofu (a replace adds and
    /// destroys).
    #[must_use]
    pub fn counts(&self) -> String {
        let count = |pred: fn(Action) -> bool| self.changes.iter().filter(|c| pred(c.action)).count();

        let add = count(|a| matches!(a, Action::Create | Action::Replace));
        let change = count(|a| a == Action::Update);
        let destroy = count(|a| matches!(a, Action::Destroy | Action::Replace));

        format!("{add} to add, {change} to change, {destroy} to destroy")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sample plan as `tofu show -json` prints it.
    const JSON: &str = include_str!("../../../tests/data/plan.json");

    /// The sample plan as `tofu show` prints it.
    const TEXT: &str = include_str!("../../../tests/data/plan.txt");

    #[test]
    fn reads_each_change_with_its_action() {
        let plan = Summary::parse(JSON, TEXT).unwrap();

        let actions: Vec<_> = plan
            .changes
            .iter()
            .map(|c| (c.address.as_str(), c.action))
            .collect();
        assert_eq!(
            actions,
            [
                ("hcloud_server.cloud-b", Action::Create),
                ("hcloud_server.cloud-c", Action::Destroy),
                ("hcloud_server.cloud-d", Action::Replace),
                ("tailscale_acl.tailnet", Action::Update),
            ]
        );
        assert_eq!(plan.counts(), "2 to add, 1 to change, 2 to destroy");
    }

    #[test]
    fn knows_the_hosts_before_the_plan() {
        let plan = Summary::parse(JSON, TEXT).unwrap();

        assert_eq!(plan.hosts_before, ["cloud-a", "cloud-c"]);
    }

    #[test]
    fn a_plan_without_changes_is_empty() {
        let plan = Summary::parse(r#"{"format_version":"1.2"}"#, "No changes.").unwrap();

        assert!(!plan.has_changes());
        assert_eq!(plan.hosts_before.len(), 0);
    }
}
