//! One resource change of an OpenTofu plan.

use std::fmt;

use serde::Deserialize;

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

/// One action OpenTofu takes on a resource. A change lists one or two of them; a replace is a
/// `delete` and a `create`, in either order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Operation {
    /// Nothing changes.
    NoOp,

    /// A new resource.
    Create,

    /// A data source is read.
    Read,

    /// A change in place.
    Update,

    /// The resource is destroyed.
    Delete,

    /// The resource leaves the state but stays in the cloud.
    Forget,
}

/// One resource of the plan.
#[derive(Deserialize)]
pub(super) struct ResourceChange {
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
    actions: Vec<Operation>,

    /// The attributes after the change.
    after: Option<serde_json::Value>,
}

/// Attributes worth showing for a create, in this order.
const KEY_ATTRIBUTES: [&str; 3] = ["server_type", "location", "image"];

impl Change {
    /// The change of `rc`, or `None` for an action Senn does not show. `text` is the plan text.
    pub(super) fn parse(rc: &ResourceChange, text: &str) -> Option<Self> {
        let action = match rc.change.actions.as_slice() {
            [Operation::Create] => Action::Create,
            [Operation::Update] => Action::Update,
            [Operation::Delete] => Action::Destroy,
            [Operation::Delete, Operation::Create] | [Operation::Create, Operation::Delete] => Action::Replace,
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

        Some(Self {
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

    const JSON: &str = include_str!("../../../../tests/data/plan.json");

    const TEXT: &str = include_str!("../../../../tests/data/plan.txt");

    /// The changes of the resources in the sample plan.
    fn changes() -> Vec<Change> {
        let plan: serde_json::Value = serde_json::from_str(JSON).unwrap();
        let values = plan["resource_changes"].clone();
        let resources: Vec<ResourceChange> = serde_json::from_value(values).unwrap();

        resources
            .iter()
            .filter_map(|rc| Change::parse(rc, TEXT))
            .collect()
    }

    #[test]
    fn shows_key_attributes_and_warns_on_destroy() {
        let changes = changes();

        assert_eq!(
            changes[0].to_string(),
            "+ create   hcloud_server.cloud-b   cx23, nbg1, ubuntu-24.04"
        );
        assert!(
            changes[1]
                .to_string()
                .contains("⚠ deletes the server and its disk")
        );
        assert!(
            changes[2]
                .to_string()
                .starts_with("± replace  hcloud_server.cloud-d")
        );
    }

    #[test]
    fn updates_carry_their_diff_block() {
        let changes = changes();

        let diff = changes[3].diff.as_deref().unwrap();
        assert!(
            diff.starts_with("  # tailscale_acl.tailnet will be updated in-place"),
            "{diff}"
        );
        assert!(diff.contains("+ tagOwners = {}"), "{diff}");
        assert!(diff.contains("# (2 unchanged attributes hidden)"), "{diff}");
        assert!(diff.contains("+ tagOwners = {}"), "{diff}");
        assert!(!diff.contains("Plan:"), "{diff}");
        assert!(!diff.contains("hcloud_server"), "{diff}");
        assert!(changes[0].diff.is_none());
    }
}
