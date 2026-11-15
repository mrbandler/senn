//! The Tailscale API: find and remove the devices of a host, and create the auth key a fresh
//! host joins with.

use std::cell::RefCell;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::Executor;
use crate::manifest::OAuth;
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

/// The answer of the device list call.
#[derive(Deserialize)]
struct Devices {
    /// The devices of the tailnet.
    devices: Vec<Device>,
}

/// The answer of the key call.
#[derive(Deserialize)]
struct AuthKey {
    /// The secret value of the key.
    key: String,
}

/// The answer of the token call.
#[derive(Deserialize)]
struct Token {
    /// The bearer token for the API.
    access_token: String,
}

/// A client for the herd's tailnet.
///
/// It fetches an access token once and keeps it for the run, because a run is short.
pub struct Tailnet<'a, E: Executor> {
    /// Calls the API.
    http: Http<'a, E>,

    /// The OAuth client settings.
    oauth: OAuth,

    /// The tags of the hosts to join.
    tags: Vec<String>,

    /// The access token of this run, after the first fetch.
    token: RefCell<Option<String>>,
}

impl<'a, E: Executor> Tailnet<'a, E> {
    /// A client that calls the API with `http` as the OAuth client `oauth`, for hosts with
    /// `tags`. It makes no request.
    #[must_use]
    pub fn new(http: Http<'a, E>, oauth: OAuth, tags: Vec<String>) -> Self {
        Self {
            http,
            oauth,
            tags,
            token: RefCell::default(),
        }
    }

    /// Removes every device of `host` and returns how many it removed. A device named
    /// exactly like another host in `herd` is that host's, never `host`'s: removing `web`
    /// keeps `web-2` if the herd has a host `web-2`. `secrets` reads the OAuth client.
    ///
    /// # Errors
    ///
    /// [`Error::TailnetScope`] if the client may not remove devices, and the errors of
    /// [`Secrets::read`] and [`Http`].
    pub async fn remove(&self, secrets: &Secrets<'_, E>, host: &str, herd: &[&str], step: &Step) -> Result<usize> {
        let token = self.token(secrets, step).await?;

        // List the devices of the host
        let url = format!("{API}/tailnet/-/devices");
        let result = self.http.get_json(&url, &token, step).await;
        let devices: Devices = Self::scoped(result)?;

        let mine: Vec<&Device> = devices
            .devices
            .iter()
            .filter(|d| d.is_of(host, herd, &self.tags))
            .collect();

        // Remove them
        for device in &mine {
            let url = format!("{API}/device/{}", device.node_id);
            let result = self.http.delete(&url, &token, step).await;

            match Self::scoped(result) {
                // Already gone.
                Err(Error::Http { status: 404, .. }) => {},
                other => other?,
            }
        }

        Ok(mine.len())
    }

    /// Creates an auth key that joins one device with the tags of the herd: single use,
    /// preauthorized and not ephemeral. A used or expired key is worthless, so a copy left on
    /// a host gives nothing away.
    ///
    /// - `secrets`: reads the OAuth client.
    /// - `expiry`: seconds until the key expires if no device uses it.
    /// - `step`: the step the API calls belong to.
    ///
    /// Returns the secret value of the key.
    ///
    /// # Errors
    ///
    /// [`Error::TailnetScope`] if the client may not create keys with these tags, and the
    /// errors of [`Secrets::read`] and [`Http`].
    pub async fn create_key(&self, secrets: &Secrets<'_, E>, expiry: u64, step: &Step) -> Result<String> {
        let token = self.token(secrets, step).await?;

        let url = format!("{API}/tailnet/-/keys");
        let body = serde_json::json!({
            "capabilities": {
                "devices": {
                    "create": {
                        "reusable": false,
                        "ephemeral": false,
                        "preauthorized": true,
                        "tags": self.tags,
                    },
                },
            },
            "expirySeconds": expiry,
        });

        let result = self.http.post_json(&url, &token, &body, step).await;
        let auth: AuthKey = Self::scoped(result)?;

        Ok(auth.key)
    }

    /// Maps a 403 from the Tailscale API to [`Error::TailnetScope`].
    fn scoped<T>(result: Result<T>) -> Result<T> {
        result.map_err(|e| match e {
            Error::Http { status: 403, .. } => Error::TailnetScope,
            other => other,
        })
    }

    /// The access token of this run. The first call fetches it with the OAuth client
    /// credentials that `secrets` reads; later calls give the same token.
    async fn token(&self, secrets: &Secrets<'_, E>, step: &Step) -> Result<String> {
        let cached = self.token.borrow().clone();
        if let Some(token) = cached {
            return Ok(token);
        }

        let id = secrets.read(&self.oauth.client_id, step).await?;
        let secret = secrets.read(&self.oauth.client_secret, step).await?;

        let url = format!("{API}/oauth/token");
        let form = [
            ("grant_type", "client_credentials"),
            ("client_id", id.as_str()),
            ("client_secret", secret.as_str()),
        ];

        let result = self.http.post_form(&url, &form, step).await;
        let token: Token = Self::scoped(result)?;

        self.token.replace(Some(token.access_token.clone()));

        Ok(token.access_token)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::event::step;
    use crate::executor::fake::Fake;

    const CLOUD_B: &str = r#"{"devices":[
      {"nodeId":"n1","name":"cloud-b.tail1234.ts.net","hostname":"cloud-b","tags":["tag:server"]},
      {"nodeId":"n2","name":"cloud-b-1.tail1234.ts.net","hostname":"cloud-b-1","tags":["tag:server"]},
      {"nodeId":"n3","name":"cloud-bee.tail1234.ts.net","hostname":"cloud-bee","tags":["tag:server"]},
      {"nodeId":"n4","name":"cloud-b-laptop.tail1234.ts.net","hostname":"cloud-b","tags":[]}
    ]}"#;

    fn tailnet(fake: &Fake) -> Tailnet<'_, Fake> {
        let http = Http::new(fake, "curl");
        let oauth = OAuth {
            client_id: "op://v/ts/id".to_owned(),
            client_secret: "op://v/ts/secret".to_owned(),
        };
        let tags = vec!["tag:server".to_owned()];

        Tailnet::new(http, oauth, tags)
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

    #[tokio::test]
    async fn removes_only_the_hosts_own_devices() {
        let deleted = Rc::default();
        let fake = api(&deleted, CLOUD_B, 200, 200);
        let secrets = Secrets::new(&fake, "backend");
        let tailnet = tailnet(&fake);

        let removed = tailnet
            .remove(&secrets, "cloud-b", &["cloud-b"], &step())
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
        let tailnet = tailnet(&fake);

        let removed = tailnet
            .remove(&secrets, "web", &["web", "web-2"], &step())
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
    async fn creates_a_single_use_key_with_the_tags_of_the_herd() {
        let fake = Fake::new(|command| match command.program.as_str() {
            "backend" => Some(r#"{"value":"v"}"#.to_owned()),
            "curl" if command.stdin.as_deref().unwrap().contains("/oauth/token") => {
                Some("{\"access_token\":\"tok\"}\n200".to_owned())
            },
            "curl" => Some("{\"id\":\"k1\",\"key\":\"tskey-auth-k1\"}\n200".to_owned()),
            _ => None,
        });
        let secrets = Secrets::new(&fake, "backend");

        let key = tailnet(&fake)
            .create_key(&secrets, 3600, &step())
            .await
            .unwrap();

        assert_eq!(key, "tskey-auth-k1");
        let config = fake.calls().last().unwrap().stdin.clone().unwrap();
        assert!(
            config.contains("url = \"https://api.tailscale.com/api/v2/tailnet/-/keys\""),
            "{config}"
        );
        let json = config
            .lines()
            .find_map(|l| l.strip_prefix("data-raw = "))
            .unwrap()
            .trim_matches('"')
            .replace("\\\"", "\"");
        let body: serde_json::Value = serde_json::from_str(&json).unwrap();
        let create = &body["capabilities"]["devices"]["create"];
        assert_eq!(create["reusable"], false);
        assert_eq!(create["ephemeral"], false);
        assert_eq!(create["preauthorized"], true);
        assert_eq!(create["tags"], serde_json::json!(["tag:server"]));
        assert_eq!(body["expirySeconds"], 3600);
    }

    #[tokio::test]
    async fn a_forbidden_delete_names_the_missing_scope() {
        let deleted = Rc::default();
        let fake = api(&deleted, CLOUD_B, 200, 403);
        let secrets = Secrets::new(&fake, "backend");
        let tailnet = tailnet(&fake);

        let err = tailnet
            .remove(&secrets, "cloud-b", &["cloud-b"], &step())
            .await
            .unwrap_err();

        assert!(matches!(err, Error::TailnetScope), "{err:?}");
    }

    #[tokio::test]
    async fn a_forbidden_listing_names_the_missing_scope() {
        let deleted = Rc::default();
        let fake = api(&deleted, CLOUD_B, 403, 200);
        let secrets = Secrets::new(&fake, "backend");
        let tailnet = tailnet(&fake);

        let err = tailnet
            .remove(&secrets, "cloud-b", &["cloud-b"], &step())
            .await
            .unwrap_err();

        assert!(matches!(err, Error::TailnetScope), "{err:?}");
    }

    #[tokio::test]
    async fn a_device_that_is_already_gone_counts_as_removed() {
        let deleted = Rc::default();
        let fake = api(&deleted, CLOUD_B, 200, 404);
        let secrets = Secrets::new(&fake, "backend");
        let tailnet = tailnet(&fake);

        let removed = tailnet
            .remove(&secrets, "cloud-b", &["cloud-b"], &step())
            .await
            .unwrap();

        assert_eq!(removed, 2);
    }

    #[tokio::test]
    async fn two_removals_fetch_the_token_once() {
        let deleted = Rc::default();
        let fake = api(&deleted, CLOUD_B, 200, 200);
        let secrets = Secrets::new(&fake, "backend");
        let tailnet = tailnet(&fake);

        for _ in 0..2 {
            tailnet
                .remove(&secrets, "cloud-b", &["cloud-b"], &step())
                .await
                .unwrap();
        }

        let tokens = fake
            .calls()
            .into_iter()
            .filter(|c| {
                c.stdin
                    .as_deref()
                    .is_some_and(|i| i.contains("/oauth/token"))
            })
            .count();
        assert_eq!(tokens, 1);
    }
}
