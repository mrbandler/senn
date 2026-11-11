//! The Tailscale API: find and remove the devices of a host.

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::Executor;
use crate::manifest::{self, OAuth};
use crate::tools::http::Http;
use crate::tools::secrets::Secrets;

/// The base URL of the Tailscale API.
const API: &str = "https://api.tailscale.com/api/v2";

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

    /// The first label of the `MagicDNS` name, `cloud-b-1` for `cloud-b-1.tail1234.ts.net`.
    fn label(&self) -> &str {
        self.name.split('.').next().unwrap_or_default()
    }
}

/// The answer of the device list call.
#[derive(Deserialize)]
struct Devices {
    /// The devices of the tailnet.
    devices: Vec<Device>,
}

/// The answer of the token call.
#[derive(Deserialize)]
struct Token {
    /// The bearer token for the API.
    access_token: String,
}

/// A client for the herd's tailnet.
pub struct Tailnet<'a, E: Executor> {
    /// Calls the API.
    http: Http<'a, E>,

    /// Reads the OAuth client secret.
    secrets: &'a Secrets<'a, E>,

    /// The OAuth client settings.
    oauth: &'a OAuth,

    /// The tags of the hosts to join.
    tags: &'a [String],
}

impl<'a, E: Executor> Tailnet<'a, E> {
    /// A client for `tailnet`, for hosts with the tags of `join`.
    ///
    /// # Errors
    ///
    /// [`Error::TailnetOAuthMissing`] if the herd has no OAuth client.
    pub fn new(
        http: Http<'a, E>,
        secrets: &'a Secrets<'a, E>,
        tailnet: &'a manifest::Tailnet,
        join: &'a manifest::Join,
    ) -> Result<Self> {
        let oauth = tailnet.oauth.as_ref().ok_or(Error::TailnetOAuthMissing)?;
        Ok(Self {
            http,
            secrets,
            oauth,
            tags: &join.tags,
        })
    }

    /// Removes every device of `host` and returns how many it removed. A device named
    /// exactly like another host in `herd` is that host's, never `host`'s: removing `web`
    /// keeps `web-2` if the herd has a host `web-2`.
    ///
    /// # Errors
    ///
    /// [`Error::TailnetScope`] if the client may not remove devices, and the errors of
    /// [`Secrets::read`] and [`Http`].
    pub async fn remove(&self, host: &str, herd: &[&str], step: &Step) -> Result<usize> {
        let token = self.token(step).await?;
        let devices: Devices = Self::scoped(
            self.http
                .get_json(&format!("{API}/tailnet/-/devices"), &token, step)
                .await,
        )?;
        let mine: Vec<&Device> = devices
            .devices
            .iter()
            .filter(|d| d.belongs_to(host, self.tags) && !herd.iter().any(|h| *h != host && d.label() == *h))
            .collect();
        for device in &mine {
            match Self::scoped(
                self.http
                    .delete(&format!("{API}/device/{}", device.node_id), &token, step)
                    .await,
            ) {
                // Already gone.
                Err(Error::Http { status: 404, .. }) => {},
                other => other?,
            }
        }

        Ok(mine.len())
    }

    /// Maps a 403 from the Tailscale API to [`Error::TailnetScope`].
    fn scoped<T>(result: Result<T>) -> Result<T> {
        result.map_err(|e| match e {
            Error::Http { status: 403, .. } => Error::TailnetScope,
            other => other,
        })
    }

    /// An access token for this run, from the OAuth client credentials.
    async fn token(&self, step: &Step) -> Result<String> {
        let id = self.secrets.read(&self.oauth.client_id, step).await?;
        let secret = self.secrets.read(&self.oauth.client_secret, step).await?;
        let token: Token = Self::scoped(
            self.http
                .post_form(
                    &format!("{API}/oauth/token"),
                    &[
                        ("grant_type", "client_credentials"),
                        ("client_id", &id),
                        ("client_secret", &secret),
                    ],
                    step,
                )
                .await,
        )?;

        Ok(token.access_token)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::event::step;
    use crate::executor::fake::Fake;
    use crate::manifest::{self, OAuth, Wait};

    const CLOUD_B: &str = r#"{"devices":[
      {"nodeId":"n1","name":"cloud-b.tail1234.ts.net","hostname":"cloud-b","tags":["tag:server"]},
      {"nodeId":"n2","name":"cloud-b-1.tail1234.ts.net","hostname":"cloud-b-1","tags":["tag:server"]},
      {"nodeId":"n3","name":"cloud-bee.tail1234.ts.net","hostname":"cloud-bee","tags":["tag:server"]},
      {"nodeId":"n4","name":"cloud-b-laptop.tail1234.ts.net","hostname":"cloud-b","tags":[]}
    ]}"#;

    fn tailnet() -> manifest::Tailnet {
        manifest::Tailnet {
            oauth: Some(OAuth {
                client_id: "op://v/ts/id".to_owned(),
                client_secret: "op://v/ts/secret".to_owned(),
            }),
        }
    }

    fn join() -> manifest::Join {
        manifest::Join {
            tags: vec!["tag:server".to_owned()],
            wait: Wait {
                timeout: 0,
                interval: 0,
            },
        }
    }

    fn step() -> Step {
        Step::new(step::Kind::Cleanup, Some("cloud-b"))
    }

    fn api(deleted: &Rc<RefCell<Vec<String>>>, devices: &'static str, get_status: u16, delete_status: u16) -> Fake {
        let deleted = Rc::clone(deleted);
        Fake::new(move |command| match command.program.as_str() {
            "backend" => Some(r#"{"value":"v"}"#.to_owned()),
            "curl" => {
                let config = command.stdin.clone().unwrap();
                if config.contains("/oauth/token") {
                    Some("{\"access_token\":\"tok\"}\n200".to_owned())
                } else if config.contains("request = \"GET\"") {
                    Some(format!("{devices}\n{get_status}"))
                } else {
                    let url = config
                        .lines()
                        .find(|l| l.starts_with("url"))
                        .unwrap()
                        .to_owned();
                    deleted.borrow_mut().push(url);
                    Some(format!("\n{delete_status}"))
                }
            },
            _ => None,
        })
    }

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

    #[tokio::test]
    async fn removes_only_the_hosts_own_devices() {
        let deleted = Rc::default();
        let fake = api(&deleted, CLOUD_B, 200, 200);
        let secrets = Secrets::new(&fake, "backend");
        let (config, join) = (tailnet(), join());
        let tailnet = Tailnet::new(Http::new(&fake, "curl"), &secrets, &config, &join).unwrap();

        let removed = tailnet
            .remove("cloud-b", &["cloud-b"], &step())
            .await
            .unwrap();

        assert_eq!(removed, 2);
        assert_eq!(
            *deleted.borrow(),
            [
                "url = \"https://api.tailscale.com/api/v2/device/n1\"",
                "url = \"https://api.tailscale.com/api/v2/device/n2\"",
            ]
        );
    }

    #[tokio::test]
    async fn keeps_the_devices_of_another_host_with_a_similar_name() {
        const WEB: &str = r#"{"devices":[
          {"nodeId":"n1","name":"web.tail1234.ts.net","tags":["tag:server"]},
          {"nodeId":"n2","name":"web-1.tail1234.ts.net","tags":["tag:server"]},
          {"nodeId":"n3","name":"web-2.tail1234.ts.net","tags":["tag:server"]}
        ]}"#;
        let deleted = Rc::default();
        let fake = api(&deleted, WEB, 200, 200);
        let secrets = Secrets::new(&fake, "backend");
        let (config, join) = (tailnet(), join());
        let tailnet = Tailnet::new(Http::new(&fake, "curl"), &secrets, &config, &join).unwrap();

        let removed = tailnet
            .remove("web", &["web", "web-2"], &step())
            .await
            .unwrap();

        assert_eq!(removed, 2);
        assert_eq!(
            *deleted.borrow(),
            [
                "url = \"https://api.tailscale.com/api/v2/device/n1\"",
                "url = \"https://api.tailscale.com/api/v2/device/n2\"",
            ]
        );
    }

    #[tokio::test]
    async fn a_forbidden_delete_names_the_missing_scope() {
        let deleted = Rc::default();
        let fake = api(&deleted, CLOUD_B, 200, 403);
        let secrets = Secrets::new(&fake, "backend");
        let (config, join) = (tailnet(), join());
        let tailnet = Tailnet::new(Http::new(&fake, "curl"), &secrets, &config, &join).unwrap();

        let err = tailnet
            .remove("cloud-b", &["cloud-b"], &step())
            .await
            .unwrap_err();

        assert!(matches!(err, Error::TailnetScope), "{err:?}");
    }

    #[tokio::test]
    async fn a_forbidden_listing_names_the_missing_scope() {
        let deleted = Rc::default();
        let fake = api(&deleted, CLOUD_B, 403, 200);
        let secrets = Secrets::new(&fake, "backend");
        let (config, join) = (tailnet(), join());
        let tailnet = Tailnet::new(Http::new(&fake, "curl"), &secrets, &config, &join).unwrap();

        let err = tailnet
            .remove("cloud-b", &["cloud-b"], &step())
            .await
            .unwrap_err();

        assert!(matches!(err, Error::TailnetScope), "{err:?}");
    }

    #[tokio::test]
    async fn a_device_that_is_already_gone_counts_as_removed() {
        let deleted = Rc::default();
        let fake = api(&deleted, CLOUD_B, 200, 404);
        let secrets = Secrets::new(&fake, "backend");
        let (config, join) = (tailnet(), join());
        let tailnet = Tailnet::new(Http::new(&fake, "curl"), &secrets, &config, &join).unwrap();

        assert_eq!(
            tailnet
                .remove("cloud-b", &["cloud-b"], &step())
                .await
                .unwrap(),
            2
        );
    }

    #[test]
    fn without_oauth_the_client_is_an_error() {
        let fake = Fake::new(|_| None);
        let secrets = Secrets::new(&fake, "backend");
        let config = manifest::Tailnet { oauth: None };
        let join = join();

        assert!(matches!(
            Tailnet::new(Http::new(&fake, "curl"), &secrets, &config, &join),
            Err(Error::TailnetOAuthMissing)
        ));
    }
}
