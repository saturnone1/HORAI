//! The HTTP client of `/api/v1`. The command line and the MCP server both go through it.

use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader},
    net::IpAddr,
    time::Duration,
};
use ureq::{http::Response, Body};

/// Longer than the server holds any answer back.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// `{code, message, field, retryable}`, from the server or in the same form from here.
#[derive(Debug)]
pub struct Error(pub Value);

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        let message = message.into();
        Self(json!({"code": code, "message": message, "field": null, "retryable": false}))
    }

    pub fn argument(name: &str, message: impl Into<String>) -> Self {
        let mut error = Self::new("invalid_arguments", message);
        error.0["field"] = name.into();
        error
    }
}

pub struct Client {
    url: String,
    timeout: Duration,
    token: Option<String>,
    agent: ureq::Agent,
}

impl Client {
    #[cfg(test)]
    pub fn new(url: &str, token: Option<String>) -> Self {
        Self::with_timeout(url, token, None)
    }

    /// `timeout` is how long to wait for the connection and for an answer to begin.
    pub fn with_timeout(url: &str, token: Option<String>, timeout: Option<Duration>) -> Self {
        let timeout = timeout.unwrap_or(ANSWER_TIMEOUT);
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // Neither a proxy nor another server may get the token.
            .proxy(None)
            .max_redirects(0)
            .timeout_connect(Some(timeout.min(CONNECT_TIMEOUT)))
            .timeout_recv_response(Some(timeout))
            .build();
        Self {
            url: url.trim_end_matches('/').to_owned(),
            timeout,
            token,
            agent: config.into(),
        }
    }

    /// The given token, or the one a local server saved. That is looked up for every request,
    /// because the server may be started after this client.
    fn token(&self) -> Option<String> {
        let saved = || is_loopback(&self.url).then(sf_web::config::saved_token);
        self.token.clone().or_else(|| saved().flatten())
    }

    /// How long the server may hold an answer back without looking dead.
    pub fn patience(&self) -> Duration {
        (self.timeout / 2).min(Duration::from_secs(1))
    }

    pub fn get(&self, path: &str) -> Result<Value> {
        self.request("GET", path, None)
    }

    /// Calls an endpoint outside `/api/v1` (such as `/healthz`).
    pub fn get_root(&self, path: &str) -> Result<Value> {
        self.finish(self.start_uri("GET", format!("{}{path}", self.url), None, None)?)
    }

    pub fn delete(&self, path: &str) -> Result<Value> {
        self.request("DELETE", path, None)
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.request("POST", path, Some(body.to_string()))
    }

    pub fn patch(&self, path: &str, body: &Value) -> Result<Value> {
        self.request("PATCH", path, Some(body.to_string()))
    }

    /// JSON answers are parsed, others returned as a string and empty ones as null.
    pub fn request(&self, method: &str, path: &str, body: Option<String>) -> Result<Value> {
        self.finish(self.start(method, path, body)?)
    }

    /// Hands every server-sent event to `on_event` with its name and id, until that returns
    /// false or the server has no more. It is an error when the connection breaks; with the last
    /// id a new call continues there.
    pub fn events(
        &self,
        path: &str,
        last_event_id: Option<&str>,
        mut on_event: impl FnMut(&str, Option<&str>, Value) -> bool,
    ) -> Result<()> {
        let uri = format!("{}/api/v1{path}", self.url);
        let reply = self.start_uri("GET", uri, None, last_event_id)?;
        if reply.status() != 200 {
            // 204: the session has ended and everything was read.
            return self.finish(reply).map(drop);
        }
        let (mut name, mut data, mut id) = (String::new(), String::new(), String::new());
        for line in BufReader::new(reply.into_body().into_reader()).lines() {
            let line = line.map_err(|e| self.unreachable(e))?;
            if let Some(value) = line.strip_prefix("event:") {
                value.trim().clone_into(&mut name);
            } else if let Some(value) = line.strip_prefix("id:") {
                value.trim().clone_into(&mut id);
            } else if let Some(value) = line.strip_prefix("data:") {
                data += value.trim();
            } else if line.is_empty() && !data.is_empty() {
                let value = serde_json::from_str(&data)
                    .map_err(|e| Error::new("invalid_answer", format!("{}: {e}", self.url)))?;
                let ev_id = (!id.is_empty()).then_some(id.as_str());
                if !on_event(&name, ev_id, value) {
                    return Ok(());
                }
                name.clear();
                data.clear();
                id.clear();
            }
        }
        Err(self.unreachable("the connection ended"))
    }

    fn unreachable(&self, reason: impl std::fmt::Display) -> Error {
        let hint = "is the server running? start it with 'horai serve'";
        let mut error = Error::new("unreachable", format!("{}: {reason}; {hint}", self.url));
        error.0["retryable"] = true.into();
        error
    }

    fn start(&self, method: &str, path: &str, body: Option<String>) -> Result<Response<Body>> {
        self.start_uri(method, format!("{}/api/v1{path}", self.url), body, None)
    }

    fn start_uri(
        &self,
        method: &str,
        uri: String,
        body: Option<String>,
        last_event_id: Option<&str>,
    ) -> Result<Response<Body>> {
        let mut request = ureq::http::Request::builder().method(method).uri(uri);
        if let Some(token) = self.token() {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        if let Some(id) = last_event_id {
            request = request.header("Last-Event-ID", id);
        }
        let invalid = |e: ureq::http::Error| Error::argument("url", e.to_string());
        let sent = match body {
            Some(body) => self.agent.run(request.body(body).map_err(invalid)?),
            None => self.agent.run(request.body(()).map_err(invalid)?),
        };
        sent.map_err(|e| match e {
            ureq::Error::Timeout(ureq::Timeout::RecvResponse) => {
                let waited = self.timeout.as_millis();
                let message = format!("{}: no answer within {waited} ms", self.url);
                let mut error = Error::new("timeout", message);
                error.0["retryable"] = true.into();
                error
            }
            e => self.unreachable(e),
        })
    }

    fn finish(&self, mut reply: Response<Body>) -> Result<Value> {
        let is_json = reply
            .headers()
            .get("content-type")
            .is_some_and(|kind| kind.as_bytes().starts_with(b"application/json"));
        // An exported log can be far larger than the default limit.
        let text = reply
            .body_mut()
            .with_config()
            .limit(u64::MAX)
            .read_to_string()
            .map_err(|e| self.unreachable(e))?;
        let status = reply.status();
        let value = if text.is_empty() {
            Value::Null
        } else if is_json {
            serde_json::from_str(&text)
                .map_err(|e| Error::new("invalid_answer", format!("{}: {e}", self.url)))?
        } else {
            Value::String(text)
        };
        if status.is_success() {
            return Ok(value);
        }
        if value["code"].is_string() {
            let mut error = Error(value);
            let message = error.0["message"].as_str().unwrap_or_default();
            if status == 405 || message.starts_with("no such endpoint") {
                let own = env!("CARGO_PKG_VERSION");
                error.0["message"] = format!(
                    "{message}; the server may be older than this horai {own}, see 'horai status'"
                )
                .into();
            }
            return Err(error);
        }
        let message = format!("{} answered {status}; it is not HORAI /api/v1", self.url);
        Err(Error::new("invalid_answer", message))
    }
}

fn is_loopback(url: &str) -> bool {
    let Ok(uri) = url.parse::<ureq::http::Uri>() else {
        return false;
    };
    let host = uri.host().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Percent-encodes one path segment or query value.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saved_token_only_goes_to_this_machine() {
        for local in [
            "http://127.0.0.1:3210",
            "http://localhost",
            "http://[::1]:1",
        ] {
            assert!(is_loopback(local), "{local}");
        }
        for other in [
            "http://10.0.0.1:3210",
            "http://localhost.evil.example",
            "http://127.0.0.1@evil.example",
            "nonsense url",
        ] {
            assert!(!is_loopback(other), "{other}");
        }
    }

    #[test]
    fn text_is_encoded_for_urls() {
        assert_eq!(encode("a/b &한?"), "a%2Fb%20%26%ED%95%9C%3F");
    }
}
