//! A short summary of an OpenTofu plan, from `tofu show -json` and `tofu show -no-color`.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;

use crate::error::Result;
use crate::manifest::Manifest;

/// Width of the verb in a line of the summary.
const VERB_WIDTH: usize = 10;

/// Width of the resource address in a line of the summary.
const ADDRESS_WIDTH: usize = 23;

/// What a plan does to one resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    /// A new resource.
    Create,

    /// A change in place.
    Update,

    /// Destroyed and created again.
    Replace,

    /// Destroyed.
    Destroy,
}

/// One resource the plan changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The resource address, for example `hcloud_server.cloud-b`.
    pub address: String,

    /// What happens to it.
    pub action: Action,

    /// Key attributes, for example `cx23, nbg1, ubuntu-24.04`, or a warning.
    pub details: String,

    /// For updates, the full diff block from the plan text.
    pub diff: Option<String>,
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let verb = match self.action {
            Action::Create => "+ create",
            Action::Update => "~ update",
            Action::Replace => "± replace",
            Action::Destroy => "- destroy",
        };
        let line = format!("{verb:<VERB_WIDTH$} {:<ADDRESS_WIDTH$} {}", self.address, self.details);
        f.write_str(line.trim_end())
    }
}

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

/// The parts of `tofu show -json` Senn reads.
#[derive(Deserialize)]
struct Json {
    /// The resource changes.
    #[serde(default)]
    resource_changes: Vec<ResourceChange>,

    /// The output changes by name.
    #[serde(default)]
    output_changes: BTreeMap<String, OutputChange>,
}

/// One resource of the plan.
#[derive(Deserialize)]
struct ResourceChange {
    /// The address of the resource.
    address: String,

    /// The resource type.
    #[serde(rename = "type")]
    kind: String,

    /// What happens to the resource.
    change: ChangeJson,
}

/// What happens to one resource.
#[derive(Deserialize)]
struct ChangeJson {
    /// The actions tofu takes, such as `create`.
    actions: Vec<String>,

    /// The attributes after the change.
    after: Option<serde_json::Value>,
}

/// One output of the plan.
#[derive(Deserialize)]
struct OutputChange {
    /// The value before the change.
    before: Option<serde_json::Value>,
}

/// Attributes worth showing for a create, in this order.
const KEY_ATTRIBUTES: [&str; 3] = ["server_type", "location", "image"];

impl Summary {
    /// Reads the summary from the JSON and the text form of the same plan.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Json`] if `json` is not a plan in the JSON format of `tofu show`.
    pub fn parse(json: &str, text: &str) -> Result<Self> {
        let plan: Json = serde_json::from_str(json)?;
        let changes = plan
            .resource_changes
            .iter()
            .filter_map(|rc| Self::change(rc, text))
            .collect();
        let hosts_before = plan
            .output_changes
            .get("hosts")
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

        let mut out = String::new();
        for change in &self.changes {
            let _ = writeln!(out, "  {change}");
            if let Some(diff) = &change.diff {
                let _ = writeln!(out, "{diff}");
            }
        }
        if diff {
            out.push_str(self.text.trim_end());
            out.push('\n');
        }
        out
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

    /// Whether `manifest` has a host that is not in the state. Holds only with changes:
    /// without them nothing is created, even if the plan doesn't list the hosts before.
    #[must_use]
    pub fn creates(&self, manifest: &Manifest) -> bool {
        manifest
            .hosts
            .keys()
            .any(|h| !self.hosts_before.contains(h))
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

    /// The change of `rc`, or `None` for an action Senn does not show. `text` is the plan text.
    fn change(rc: &ResourceChange, text: &str) -> Option<Change> {
        let actions: Vec<&str> = rc.change.actions.iter().map(String::as_str).collect();
        let action = match actions.as_slice() {
            ["create"] => Action::Create,
            ["update"] => Action::Update,
            ["delete"] => Action::Destroy,
            ["delete", "create"] | ["create", "delete"] => Action::Replace,
            _ => return None,
        };
        let details = match action {
            Action::Create => Self::attributes(rc.change.after.as_ref()),
            Action::Destroy | Action::Replace if rc.kind.ends_with("_server") => {
                "⚠ deletes the server and its disk".to_owned()
            },
            Action::Destroy | Action::Replace => "⚠ deletes it".to_owned(),
            Action::Update => String::new(),
        };
        let diff = (action == Action::Update)
            .then(|| Self::block(text, &rc.address))
            .flatten();

        Some(Change {
            address: rc.address.clone(),
            action,
            details,
            diff,
        })
    }

    /// The key attributes found in `values`, joined by commas.
    fn attributes(values: Option<&serde_json::Value>) -> String {
        KEY_ATTRIBUTES
            .iter()
            .filter_map(|key| values?.get(key)?.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The block of `address` in the plan text: from its `# <address> will be …` line to the
    /// line before the next resource or the `Plan:` line, without trailing blank lines.
    fn block(text: &str, address: &str) -> Option<String> {
        let header = format!("# {address} will be");
        let mut lines = text
            .lines()
            .skip_while(|l| !l.trim_start().starts_with(&header));
        let first = lines.next()?;
        // A new resource header is a `# ` line at the indentation of this one; deeper ones,
        // like `# (2 unchanged attributes hidden)`, belong to the block.
        let indent = first.len() - first.trim_start().len();
        let rest = lines.take_while(|l| {
            let own = l.len() - l.trim_start().len() == indent && l.trim_start().starts_with("# ");
            !own && !l.starts_with("Plan:")
        });
        let mut block = std::iter::once(first)
            .chain(rest)
            .collect::<Vec<_>>()
            .join("\n");
        block.truncate(block.trim_end().len());
        Some(block)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;

    const JSON: &str = include_str!("../../../tests/data/plan.json");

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
    fn shows_key_attributes_and_warns_on_destroy() {
        let plan = Summary::parse(JSON, TEXT).unwrap();

        assert_eq!(
            plan.changes[0].to_string(),
            "+ create   hcloud_server.cloud-b   cx23, nbg1, ubuntu-24.04"
        );
        assert!(
            plan.changes[1]
                .to_string()
                .contains("⚠ deletes the server and its disk")
        );
        assert!(
            plan.changes[2]
                .to_string()
                .starts_with("± replace  hcloud_server.cloud-d")
        );
    }

    #[test]
    fn updates_carry_their_diff_block() {
        let plan = Summary::parse(JSON, TEXT).unwrap();

        let diff = plan.changes[3].diff.as_deref().unwrap();
        assert!(
            diff.starts_with("  # tailscale_acl.tailnet will be updated in-place"),
            "{diff}"
        );
        assert!(diff.contains("+ tagOwners = {}"), "{diff}");
        assert!(diff.contains("# (2 unchanged attributes hidden)"), "{diff}");
        assert!(diff.contains("+ tagOwners = {}"), "{diff}");
        assert!(!diff.contains("Plan:"), "{diff}");
        assert!(!diff.contains("hcloud_server"), "{diff}");
        assert!(plan.changes[0].diff.is_none());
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
