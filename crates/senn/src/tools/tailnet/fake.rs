//! A fake Tailscale API for tests: it answers the requests of [`Tailnet`](super::Tailnet) and
//! records what they change.

use std::cell::RefCell;

use super::API;
use crate::tools::http::Method;
use crate::tools::http::Response;
use crate::tools::http::fake::{Body, Request};

/// The device list of the flow tests: `cloud-a` and `cloud-c`.
const DEVICES: &str = r#"{"devices":[
  {"nodeId":"n1","name":"cloud-a.tail1234.ts.net","tags":["tag:server"]},
  {"nodeId":"n3","name":"cloud-c.tail1234.ts.net","tags":["tag:server"]}
]}"#;

/// The Tailscale API: settings for its answers and records of the calls that change something.
pub struct Api {
    /// The body of the device list.
    devices: String,

    /// The status of the device list.
    list_status: u16,

    /// The status of each delete.
    delete_status: u16,

    /// The IDs of the deleted devices, in order.
    deleted: RefCell<Vec<String>>,

    /// The bodies of the created keys, in order.
    keys: RefCell<Vec<serde_json::Value>>,
}

impl Default for Api {
    /// An API that lists `cloud-a` and `cloud-c` and answers every call with status 200.
    fn default() -> Self {
        Self {
            devices: DEVICES.to_owned(),
            list_status: 200,
            delete_status: 200,
            deleted: RefCell::default(),
            keys: RefCell::default(),
        }
    }
}

impl Api {
    /// This API with `body` as the device list.
    pub fn devices(mut self, body: &str) -> Self {
        body.clone_into(&mut self.devices);

        self
    }

    /// This API with `status` as the status of the device list.
    pub const fn list_status(mut self, status: u16) -> Self {
        self.list_status = status;

        self
    }

    /// This API with `status` as the status of each delete.
    pub const fn delete_status(mut self, status: u16) -> Self {
        self.delete_status = status;

        self
    }

    /// The IDs of the deleted devices, in order.
    pub fn deleted(&self) -> Vec<String> {
        self.deleted.borrow().clone()
    }

    /// The bodies of the created keys, in order.
    pub fn keys(&self) -> Vec<serde_json::Value> {
        self.keys.borrow().clone()
    }

    /// Whether `request` creates an auth key.
    pub fn creates_key(request: &Request) -> bool {
        request.method == Method::Post && request.url == format!("{API}/tailnet/-/keys")
    }

    /// Whether `request` asks for an access token.
    pub fn asks_token(request: &Request) -> bool {
        request.method == Method::Post && request.url == format!("{API}/oauth/token")
    }

    /// Answers `request` and records what it changes.
    ///
    /// Returns the output of curl, or `None` for a URL that the API doesn't know.
    pub fn answer(&self, request: &Request) -> Option<String> {
        if Self::asks_token(request) {
            return Some(Response::encode(200, r#"{"access_token":"tok"}"#));
        }

        if Self::creates_key(request) {
            if let Body::Json(json) = &request.body {
                self.keys.borrow_mut().push(json.clone());
            }

            return Some(Response::encode(200, r#"{"id":"k1","key":"tskey-auth-k1"}"#));
        }

        if request.method == Method::Get && request.url == format!("{API}/tailnet/-/devices") {
            return Some(Response::encode(self.list_status, &self.devices));
        }

        let id = request.url.strip_prefix(&format!("{API}/device/"))?;
        if request.method != Method::Delete {
            return None;
        }

        self.deleted.borrow_mut().push(id.to_owned());

        Some(Response::encode(self.delete_status, ""))
    }
}
