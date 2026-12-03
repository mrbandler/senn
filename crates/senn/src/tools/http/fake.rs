//! Test decoder for the curl calls of [`Http`](super::Http): the inverse of its writers.

use std::path::Path;

use super::{Method, Response};
use crate::executor::Command;

/// The body of a decoded request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// No body.
    Empty,

    /// Form fields, as key and value.
    Form(Vec<(String, String)>),

    /// A JSON document.
    Json(serde_json::Value),
}

/// One request that [`Http`](super::Http) sent to curl.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// The HTTP method.
    pub method: Method,

    /// The URL.
    pub url: String,

    /// The bearer token, if the request has one.
    pub token: Option<String>,

    /// What the request sends.
    pub body: Body,
}

impl Request {
    /// Decodes `command`.
    ///
    /// Returns `None` if the program is not curl or the config on its stdin is not one that
    /// [`Http`](super::Http) writes.
    pub fn of(command: &Command) -> Option<Self> {
        let program = Path::new(&command.program).file_name()?.to_str()?;
        if program != "curl" {
            return None;
        }

        let mut url = None;
        let mut method = None;
        let mut token = None;
        let mut form = Vec::new();
        let mut json = None;

        for line in command.stdin.as_deref()?.lines() {
            let Some((key, value)) = line.split_once(" = ") else {
                continue;
            };
            let value = Self::unquote(value)?;

            match key {
                "url" => url = Some(value),
                "request" => method = Self::method(&value),
                "header" => token = token.or_else(|| Self::bearer(&value)),
                "data-urlencode" => {
                    let (key, value) = value.split_once('=')?;
                    form.push((key.to_owned(), value.to_owned()));
                },
                "data-raw" => json = Some(serde_json::from_str(&value).ok()?),
                _ => {},
            }
        }

        Some(Self {
            method: method?,
            url: url?,
            token,
            body: Self::body(form, json),
        })
    }

    /// The method that is written as `name`.
    fn method(name: &str) -> Option<Method> {
        [Method::Get, Method::Post, Method::Delete]
            .into_iter()
            .find(|m| m.as_str() == name)
    }

    /// The token of the header `header`, if it is an `Authorization: Bearer` header.
    fn bearer(header: &str) -> Option<String> {
        header
            .strip_prefix("Authorization: Bearer ")
            .map(str::to_owned)
    }

    /// The body that the `form` fields and the `json` document make.
    fn body(form: Vec<(String, String)>, json: Option<serde_json::Value>) -> Body {
        match json {
            Some(json) => Body::Json(json),
            None if form.is_empty() => Body::Empty,
            None => Body::Form(form),
        }
    }

    /// The text inside a quoted curl config string: the inverse of `Http::quote`.
    ///
    /// Returns `None` if `value` is not quoted.
    fn unquote(value: &str) -> Option<String> {
        let inner = value.strip_prefix('"')?.strip_suffix('"')?;

        let mut text = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            text.push(if c == '\\' { chars.next()? } else { c });
        }

        Some(text)
    }
}

impl Response {
    /// The output of curl for an answer: the body, a newline and the status line that
    /// `write-out` adds. The inverse of `Http::response`.
    pub fn encode(status: u16, body: &str) -> String {
        format!("{body}\n{status}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Step, step};
    use crate::executor::fake::Fake;
    use crate::tools::http::{Body as Wire, Http};

    /// The step the tests run in.
    fn step() -> Step {
        Step::new(step::Kind::Cleanup, Some("cloud-b"))
    }

    /// Sends one request with `method` and `wire` to a fake curl that answers 200, and decodes it.
    async fn round_trip(method: Method, token: Option<&str>, wire: Wire<'_>) -> Request {
        let fake = Fake::new(|_| Some(Response::encode(200, "{}")));

        Http::new(&fake, "curl")
            .send(method, "https://api.example/a?q=\"1\"", token, wire, &step())
            .await
            .unwrap();

        Request::of(&fake.calls()[0]).unwrap()
    }

    #[tokio::test]
    async fn every_method_survives_a_round_trip() {
        for method in [Method::Get, Method::Post, Method::Delete] {
            let request = round_trip(method, Some("tok"), Wire::Empty).await;

            assert_eq!(request.method, method);
            assert_eq!(request.url, "https://api.example/a?q=\"1\"");
            assert_eq!(request.token.as_deref(), Some("tok"));
            assert_eq!(request.body, Body::Empty);
        }
    }

    #[tokio::test]
    async fn a_form_with_quotes_and_backslashes_survives_a_round_trip() {
        let form = [("a", "x\"y"), ("b", "c\\d=e")];

        let request = round_trip(Method::Post, None, Wire::Form(&form)).await;

        let expected = vec![
            ("a".to_owned(), "x\"y".to_owned()),
            ("b".to_owned(), "c\\d=e".to_owned()),
        ];
        assert_eq!(request.token, None);
        assert_eq!(request.body, Body::Form(expected));
    }

    #[tokio::test]
    async fn a_json_body_with_quotes_and_backslashes_survives_a_round_trip() {
        let json = serde_json::json!({ "a": "x\"y\\z" });

        let request = round_trip(Method::Post, Some("tok"), Wire::Json(&json.to_string())).await;

        assert_eq!(request.body, Body::Json(json));
    }

    #[tokio::test]
    async fn an_encoded_response_is_read_back() {
        let fake = Fake::new(|_| Some(Response::encode(404, "{\"a\":1}")));

        let response = Http::new(&fake, "curl")
            .send(Method::Get, "https://api.example/a", None, Wire::Empty, &step())
            .await
            .unwrap();

        assert_eq!(
            response,
            Response {
                status: 404,
                body: "{\"a\":1}".to_owned()
            }
        );
    }

    #[test]
    fn other_programs_are_not_decoded() {
        let command = Command::new("ssh").stdin("url = \"x\"").build();

        assert_eq!(Request::of(&command), None);
    }
}
