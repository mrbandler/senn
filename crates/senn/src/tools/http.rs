//! Small JSON calls to HTTP APIs, made with curl through the [`Executor`].
//!
//! Secrets (tokens, client secrets) go to curl on stdin as a config file, never into
//! arguments; the response is captured, so it never reaches the output or the log.

use std::fmt::Write as _;

use serde::de::DeserializeOwned;

use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::{Command, Executor};

/// An HTTP method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Method {
    /// GET.
    Get,

    /// POST.
    Post,

    /// DELETE.
    Delete,
}

impl Method {
    /// The method name as it appears on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Delete => "DELETE",
        }
    }
}

/// A response: status code and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The HTTP status code.
    pub status: u16,

    /// The body as text.
    pub body: String,
}

/// An HTTP client backed by curl.
pub struct Http<'a, E: Executor> {
    /// Runs curl.
    executor: &'a E,

    /// The curl program.
    curl: String,
}

impl<'a, E: Executor> Http<'a, E> {
    /// A client that runs `curl` (the manifest's tool path).
    #[must_use]
    pub fn new(executor: &'a E, curl: &str) -> Self {
        Self {
            executor,
            curl: curl.to_owned(),
        }
    }

    /// Sends one request and returns the response, whatever its status.
    ///
    /// # Errors
    ///
    /// [`Error::NewlineInHttpValue`] if a value contains a newline, [`Error::NoHttpStatus`] if
    /// curl's output has no status line, and the errors of [`Executor::run`] if curl fails (for
    /// example, no network).
    pub async fn send(
        &self,
        method: Method,
        url: &str,
        token: Option<&str>,
        form: &[(&str, &str)],
        step: &Step,
    ) -> Result<Response> {
        let config = Self::config(method, url, token, form)?;

        let command = &Command::new(&self.curl)
            .args(["--config", "-"])
            .stdin(config)
            .capture()
            .build();

        let out = self.executor.run(command, step).await?;

        Self::response(url, &out)
    }

    /// The curl config of one request: quoted values, read by curl from stdin.
    fn config(method: Method, url: &str, token: Option<&str>, form: &[(&str, &str)]) -> Result<String> {
        let url = Self::quote(url)?;
        let method = Self::quote(method.as_str())?;
        let mut config =
            format!("silent\nshow-error\nurl = {url}\nrequest = {method}\nwrite-out = \"\\n%{{http_code}}\"\n");

        if let Some(token) = token {
            let header = format!("Authorization: Bearer {token}");
            let header = Self::quote(&header)?;
            let _ = writeln!(config, "header = {header}");
        }

        for (key, value) in form {
            let pair = format!("{key}={value}");
            let pair = Self::quote(&pair)?;
            let _ = writeln!(config, "data-urlencode = {pair}");
        }

        Ok(config)
    }

    /// Splits the output of curl into body and the status line that `write-out` adds.
    fn response(url: &str, out: &str) -> Result<Response> {
        let (body, status) = out
            .trim_end()
            .rsplit_once('\n')
            .unwrap_or_else(|| ("", out.trim()));

        let status = status
            .parse()
            .map_err(|_| Error::NoHttpStatus(url.to_owned()))?;

        Ok(Response {
            status,
            body: body.to_owned(),
        })
    }

    /// GET `url` with a bearer token and parse the JSON body.
    ///
    /// # Errors
    ///
    /// The errors of [`Http::send`], [`Error::Http`] for a status outside 200..300, and
    /// [`Error::Json`] if the body doesn't parse.
    pub async fn get_json<T: DeserializeOwned>(&self, url: &str, token: &str, step: &Step) -> Result<T> {
        let response = self.send(Method::Get, url, Some(token), &[], step).await?;
        let response = Self::ok(url, response)?;

        Ok(serde_json::from_str(&response.body)?)
    }

    /// POST `form` (URL-encoded) to `url` and parse the JSON body.
    ///
    /// # Errors
    ///
    /// The errors of [`Http::get_json`].
    pub async fn post_form<T: DeserializeOwned>(&self, url: &str, form: &[(&str, &str)], step: &Step) -> Result<T> {
        let response = self.send(Method::Post, url, None, form, step).await?;
        let response = Self::ok(url, response)?;

        Ok(serde_json::from_str(&response.body)?)
    }

    /// DELETE `url` with a bearer token.
    ///
    /// # Errors
    ///
    /// The errors of [`Http::send`], and [`Error::Http`] for a status outside 200..300.
    pub async fn delete(&self, url: &str, token: &str, step: &Step) -> Result<()> {
        let response = self
            .send(Method::Delete, url, Some(token), &[], step)
            .await?;

        Self::ok(url, response).map(drop)
    }

    /// `response` if its status is 2xx, otherwise an error for `url`.
    fn ok(url: &str, response: Response) -> Result<Response> {
        if (200..300).contains(&response.status) {
            Ok(response)
        } else {
            Err(Error::Http {
                url: url.to_owned(),
                status: response.status,
            })
        }
    }

    /// `value` as a quoted curl config string.
    ///
    /// # Errors
    ///
    /// [`Error::NewlineInHttpValue`] if `value` contains a newline, which a config line cannot hold.
    pub(crate) fn quote(value: &str) -> Result<String> {
        if value.contains(['\n', '\r']) {
            return Err(Error::NewlineInHttpValue);
        }

        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");

        Ok(format!("\"{escaped}\""))
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::event::{Step, step};
    use crate::executor::fake::Fake;

    fn step() -> Step {
        Step::new(step::Kind::Cleanup, Some("cloud-b"))
    }

    #[tokio::test]
    async fn sends_secrets_on_stdin_and_reads_the_status() {
        let fake = Fake::new(|_| Some("{\"ok\":true}\n200".to_owned()));
        let http = Http::new(&fake, "curl");

        let response = http
            .send(
                Method::Post,
                "https://api.example/token",
                None,
                &[("client_secret", "s3cret")],
                &step(),
            )
            .await
            .unwrap();

        assert_eq!(response.status, 200);
        assert_eq!(response.body, "{\"ok\":true}");
        let call = &fake.calls()[0];
        assert_eq!(call.args, ["--config", "-"]);
        assert!(call.capture);
        let config = call.stdin.as_deref().unwrap();
        assert!(config.contains("url = \"https://api.example/token\""), "{config}");
        assert!(config.contains("request = \"POST\""), "{config}");
        assert!(config.contains("data-urlencode = \"client_secret=s3cret\""), "{config}");
        assert!(!call.args.iter().any(|a| a.contains("s3cret")));
    }

    #[tokio::test]
    async fn a_bearer_token_goes_into_a_header() {
        let fake = Fake::new(|_| Some("\n204".to_owned()));

        Http::new(&fake, "curl")
            .delete("https://api.example/device/n1", "tok", &step())
            .await
            .unwrap();

        let config = fake.calls()[0].stdin.clone().unwrap();
        assert!(config.contains("header = \"Authorization: Bearer tok\""), "{config}");
        assert!(config.contains("request = \"DELETE\""), "{config}");
    }

    #[tokio::test]
    async fn an_error_status_is_an_error_with_the_url() {
        let fake = Fake::new(|_| Some("{\"message\":\"forbidden\"}\n403".to_owned()));

        let err = Http::new(&fake, "curl")
            .delete("https://api.example/x", "tok", &step())
            .await
            .unwrap_err();

        assert!(
            matches!(err, Error::Http { status: 403, ref url } if url == "https://api.example/x"),
            "{err:?}"
        );
    }

    #[test]
    fn config_values_are_escaped() {
        assert_eq!(Http::<Fake>::quote(r#"a"b\c"#).unwrap(), r#""a\"b\\c""#);
        assert!(matches!(
            Http::<Fake>::quote("two\nlines"),
            Err(Error::NewlineInHttpValue)
        ));
    }
}
