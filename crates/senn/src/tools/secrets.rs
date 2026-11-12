//! Client side of the secrets backend protocol (see [`senn-protocol`](https://docs.rs/senn-protocol)).

use std::borrow::Borrow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;

use senn_protocol::{Request, Response};
use serde::Deserialize;

use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::{Command, Executor};

/// Reads secrets through a backend program.
pub struct Secrets<'a, E: Executor> {
    /// Runs the backend.
    executor: &'a E,

    /// The backend program.
    program: String,

    /// The values read in this run, by reference, so the backend reads each reference
    /// once. The values stay in memory until the run ends. Senn never logs them.
    cache: RefCell<HashMap<String, String>>,
}

impl<'a, E: Executor> Secrets<'a, E> {
    /// A client for the backend at `program` (the `backend` path of the manifest).
    #[must_use]
    pub fn new(executor: &'a E, program: &str) -> Self {
        Self {
            executor,
            program: program.to_owned(),
            cache: RefCell::default(),
        }
    }

    /// Reads the secret at `reference`.
    ///
    /// The backend runs once per reference and run; a second read of the same reference
    /// gives the value from memory. A failed read is not kept, so the next read tries
    /// again. The backend gets the request on stdin and nothing else. Its stderr shows as
    /// output of the step. The backend must not prompt in the terminal (1Password asks in
    /// its own window).
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`] if the backend can't start or fails, and
    /// [`Error::Protocol`] if its response is not valid. The error names the reference,
    /// never the output, because the output can contain the secret.
    pub async fn read(&self, reference: &str, step: &Step) -> Result<String> {
        let cached = self.cache.borrow().get(reference).cloned();
        if let Some(value) = cached {
            return Ok(value);
        }

        let request = Request::read(reference);
        let request = serde_json::to_string(&request)?;
        let command = &Command::new(&self.program).stdin(request).capture().build();
        let out = self.executor.run(command, step).await?;

        let invalid = || {
            Error::Protocol(format!(
                "the secrets backend returned an invalid response for {reference}"
            ))
        };
        let response: Response = serde_json::from_str(&out).map_err(|_| invalid())?;

        let value = response.value;
        self.cache
            .borrow_mut()
            .insert(reference.to_owned(), value.clone());

        Ok(value)
    }
}

/// The name of a host secret, checked to be safe.
///
/// Secret names become file names in the secrets directory of each host and appear in
/// remote shell commands, so only lowercase ASCII letters, digits and dashes are allowed.
/// The manifest checks every name while it parses.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct Name(String);

impl Name {
    /// The name as a string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Name {
    type Error = Error;

    fn try_from(name: String) -> Result<Self> {
        let ok = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if ok {
            Ok(Self(name))
        } else {
            Err(Error::InvalidSecretName(name))
        }
    }
}

impl Borrow<str> for Name {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::event::step;
    use crate::executor::fake::Fake;

    fn step() -> Step {
        Step::new(step::Kind::Plan, None)
    }

    #[tokio::test]
    async fn reads_through_the_backend_protocol() {
        let fake = Fake::new(|command| {
            let req: serde_json::Value = serde_json::from_str(command.stdin.as_deref().unwrap()).unwrap();
            assert_eq!(req["protocol"], 1);
            assert_eq!(req["action"], "read");
            assert_eq!(req["ref"], "op://v/i/f");
            Some(r#"{"value":"s3cret\n"}"#.to_owned())
        });

        let value = Secrets::new(&fake, "backend")
            .read("op://v/i/f", &step())
            .await
            .unwrap();

        assert_eq!(value, "s3cret\n");
        assert_eq!(fake.programs(), ["backend"]);
        assert!(fake.calls()[0].capture);
    }

    #[tokio::test]
    async fn invalid_json_names_the_reference_not_the_output() {
        let fake = Fake::new(|_| Some("leaked-value".to_owned()));
        let err = Secrets::new(&fake, "backend")
            .read("op://v/i/f", &step())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("op://v/i/f"), "{err}");
        assert!(!err.contains("leaked-value"), "{err}");
    }

    #[tokio::test]
    async fn reads_each_reference_once() {
        let fake = Fake::new(|_| Some(r#"{"value":"s3cret"}"#.to_owned()));
        let secrets = Secrets::new(&fake, "backend");

        let first = secrets.read("op://v/i/f", &step()).await.unwrap();
        let second = secrets.read("op://v/i/f", &step()).await.unwrap();

        assert_eq!(first, "s3cret");
        assert_eq!(second, "s3cret");
        assert_eq!(fake.calls().len(), 1);
    }

    #[tokio::test]
    async fn a_failed_read_is_not_kept() {
        let fake = Fake::new(|_| None);
        let secrets = Secrets::new(&fake, "backend");

        let _ = secrets.read("x", &step()).await;
        let _ = secrets.read("x", &step()).await;

        assert_eq!(fake.calls().len(), 2);
    }

    #[tokio::test]
    async fn backend_failure_is_an_error() {
        let fake = Fake::new(|_| None);
        let result = Secrets::new(&fake, "backend").read("x", &step()).await;
        assert!(matches!(result, Err(Error::Failed { .. })), "{result:?}");
    }

    #[test]
    fn secret_names_are_restricted() {
        assert!(Name::try_from("tailscale-authkey".to_owned()).is_ok());
        for bad in ["", "../x", "a b", "A", "x;rm", "a/b"] {
            assert!(Name::try_from(bad.to_owned()).is_err(), "{bad} accepted");
        }
    }
}
