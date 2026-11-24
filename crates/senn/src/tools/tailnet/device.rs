//! A device of the tailnet and whether it belongs to a host.

use serde::Deserialize;

/// A device in the tailnet, with the fields Senn reads.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    /// The preferred device ID.
    pub node_id: String,

    /// The `MagicDNS` name, for example `cloud-b-1.tail1234.ts.net`.
    pub name: String,

    /// The device's tags.
    #[serde(default)]
    pub tags: Vec<String>,
}

impl Device {
    /// Whether this device is (or was) `host`: the first label of its `MagicDNS` name is
    /// `host` or `host-<digits>`, and it carries every tag in `tags`.
    #[must_use]
    pub fn belongs_to(&self, host: &str, tags: &[String]) -> bool {
        let label = self.label();
        let named = label == host
            || label
                .strip_prefix(host)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));

        named && tags.iter().all(|t| self.tags.contains(t))
    }

    /// Whether this device is a device of `host` in `herd`: it belongs to `host` (see
    /// [`Device::belongs_to`]) and is not named exactly like another host of `herd`.
    #[must_use]
    pub fn is_of(&self, host: &str, herd: &[&str], tags: &[String]) -> bool {
        let label = self.label();
        let other = herd.iter().any(|h| *h != host && label == *h);

        self.belongs_to(host, tags) && !other
    }

    /// The first label of the `MagicDNS` name, `cloud-b-1` for `cloud-b-1.tail1234.ts.net`.
    fn label(&self) -> &str {
        self.name.split('.').next().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_belongs_to_a_host_by_name_and_tags() {
        let tags = ["tag:server".to_owned()];
        let device = |name: &str, tags: &[&str]| Device {
            node_id: "n".to_owned(),
            name: format!("{name}.tail1234.ts.net"),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        };

        assert!(device("cloud-b", &["tag:server"]).belongs_to("cloud-b", &tags));
        assert!(device("cloud-b-1", &["tag:server"]).belongs_to("cloud-b", &tags));
        assert!(!device("cloud-bee", &["tag:server"]).belongs_to("cloud-b", &tags));
        assert!(!device("cloud-b-laptop", &["tag:server"]).belongs_to("cloud-b", &tags));
        assert!(!device("cloud-b", &[]).belongs_to("cloud-b", &tags));
    }

    #[test]
    fn a_device_named_like_another_host_is_not_of_the_host() {
        let tags = ["tag:server".to_owned()];
        let device = |name: &str| Device {
            node_id: "n".to_owned(),
            name: format!("{name}.tail1234.ts.net"),
            tags: tags.to_vec(),
        };
        let herd = ["web", "web-2"];

        assert!(device("web").is_of("web", &herd, &tags));
        assert!(device("web-1").is_of("web", &herd, &tags));
        assert!(!device("web-2").is_of("web", &herd, &tags));
        assert!(device("web-2").is_of("web-2", &herd, &tags));
    }
}
