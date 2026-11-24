//! Client side of the secrets backend protocol (see [`senn-protocol`](https://docs.rs/senn-protocol)).

mod name;

use std::cell::RefCell;
use std::collections::HashMap;

use senn_protocol::{Request, Response};

use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::{Command, Executor};

pub use name::Name;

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
    /// [`Error::InvalidSecretResponse`] if its response is not valid. The error names the reference,
    /// never the output, because the output can contain the secret.
    pub async fn read(&self, reference: &str, step: &Step) -> Result<String> {
        let cached = self.cache.borrow().get(reference).cloned();
        if let Some(value) = cached {
            return Ok(value);
        }

        let request = Request::read(reference);
        let request = serde_json::to_string(&request)?;
        let command = &Command::new(&self.program).stdin(request).capture().build();
        let result = self.executor.run(command, step).await?;

        let response: Response =
            serde_json::from_str(&result).map_err(|_| Error::InvalidSecretResponse(reference.to_owned()))?;

        let value = response.value;
        self.cache
            .borrow_mut()
            .insert(reference.to_owned(), value.clone());

        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::step;
    use crate::executor::fake::Fake;

    /// The step the tests run in.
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
}
