//! Who may call the server.
//!
//! * The `Host` must be a loopback name with the port of this server. That stops DNS rebinding.
//! * A browser page must come from this server. `Origin` shows that, and for the requests where
//!   browsers leave it out (same-origin GET), `Sec-Fetch-Site`; pages can set neither.
//! * Everything else, such as an agent or a script, needs the bearer token.
//!
//! Another program of the same machine can imitate a browser, so this separates web pages from
//! the server and is not a boundary between local users.

use crate::error::ApiError;
use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{net::SocketAddr, sync::Arc};

#[derive(Clone)]
pub struct Access {
    hosts: Arc<[String]>,
    allow_any_host: bool,
    /// `None` lets callers without a browser in without a token.
    token: Option<Arc<str>>,
}

impl Access {
    #[cfg(test)]
    pub fn new(address: SocketAddr, token: Option<String>) -> Self {
        Self::with_hosts(address, token, Vec::new())
    }

    pub fn with_hosts(
        address: SocketAddr,
        token: Option<String>,
        extra_hosts: Vec<String>,
    ) -> Self {
        let port = address.port();
        let allow_any_host = extra_hosts.iter().any(|h| h == "*");
        let mut hosts = vec![
            address.to_string(),
            format!("127.0.0.1:{port}"),
            format!("localhost:{port}"),
        ];
        for h in extra_hosts {
            if h != "*" && !hosts.iter().any(|known| known.eq_ignore_ascii_case(&h)) {
                hosts.push(h);
            }
        }
        Self {
            hosts: hosts.into(),
            allow_any_host,
            token: token.map(Into::into),
        }
    }

    fn check_host<'a>(&'a self, headers: &'a HeaderMap) -> Result<&'a str, ApiError> {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
        if self.allow_any_host {
            return host.filter(|h| !h.trim().is_empty()).ok_or_else(|| {
                ApiError::new(
                    StatusCode::FORBIDDEN,
                    "forbidden_host",
                    format!("use http://{}", self.hosts[0]),
                )
                .field("Host")
            });
        }
        self.hosts
            .iter()
            .find(|known| host.is_some_and(|host| host.eq_ignore_ascii_case(known)))
            .map(String::as_str)
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::FORBIDDEN,
                    "forbidden_host",
                    format!("use http://{}", self.hosts[0]),
                )
                .field("Host")
            })
    }

    fn check_caller(&self, headers: &HeaderMap, host: &str) -> Result<(), ApiError> {
        let foreign = |field| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden_origin",
                "requests from other web pages are not allowed",
            )
            .field(field)
        };
        if let Some(origin) = headers.get(header::ORIGIN) {
            let ok = origin.as_bytes() == format!("http://{host}").as_bytes()
                || (self.allow_any_host
                    && origin.as_bytes() == format!("https://{host}").as_bytes());
            return if ok { Ok(()) } else { Err(foreign("Origin")) };
        }
        match headers.get("sec-fetch-site").map(HeaderValue::as_bytes) {
            Some(b"same-origin") => return Ok(()),
            // "none": typed into the address bar, not sent by a page.
            None | Some(b"none") => {}
            Some(_) => return Err(foreign("Sec-Fetch-Site")),
        }
        let Some(token) = &self.token else {
            return Ok(());
        };
        let given = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, given)| given.trim());
        if given.is_some_and(|given| same(given.as_bytes(), token.as_bytes())) {
            return Ok(());
        }
        Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "send 'Authorization: Bearer <token>'; the server prints where the token is stored",
        )
        .field("Authorization"))
    }
}

/// Compares without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (a, b)| acc | (a ^ b)) == 0
}

/// For every route.
pub async fn local_host(State(access): State<Access>, request: Request, next: Next) -> Response {
    if let Err(error) = access.check_host(request.headers()) {
        return error.into_response();
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// For the API.
pub async fn known_caller(State(access): State<Access>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let checked = access
        .check_host(headers)
        .and_then(|host| access.check_caller(headers, host));
    let mut response = match checked {
        Ok(()) => next.run(request).await,
        Err(error) => error.into_response(),
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(token: Option<&str>, headers: &[(&'static str, &str)]) -> Result<(), &'static str> {
        let access = Access::new("127.0.0.1:4000".parse().unwrap(), token.map(Into::into));
        let headers: HeaderMap = headers
            .iter()
            .map(|(name, value)| {
                (
                    header::HeaderName::from_static(name),
                    value.parse().unwrap(),
                )
            })
            .collect();
        let host = access.check_host(&headers).map_err(|e| e.code)?;
        access.check_caller(&headers, host).map_err(|e| e.code)
    }

    #[test]
    fn hosts_origins_and_tokens() {
        const OK: Result<(), &str> = Ok(());
        let host = ("host", "127.0.0.1:4000");
        let auth = |v| ("authorization", v);
        for (headers, expected) in [
            (vec![], Err("forbidden_host")),
            (
                vec![("host", "evil.example:4000"), auth("Bearer t")],
                Err("forbidden_host"),
            ),
            (
                vec![("host", "127.0.0.1:3210"), auth("Bearer t")],
                Err("forbidden_host"),
            ),
            (
                vec![("host", "127.0.0.1"), auth("Bearer t")],
                Err("forbidden_host"),
            ),
            (vec![host], Err("unauthorized")),
            (vec![host, auth("Bearer x")], Err("unauthorized")),
            (vec![host, auth("Bearer tt")], Err("unauthorized")),
            (vec![host, auth("Basic t")], Err("unauthorized")),
            (vec![host, auth("Bearer t")], OK),
            (vec![("host", "localhost:4000"), auth("bearer t")], OK),
            (vec![host, ("origin", "http://127.0.0.1:4000")], OK),
            (vec![host, ("sec-fetch-site", "same-origin")], OK),
            (vec![host, ("sec-fetch-site", "none")], Err("unauthorized")),
            // Loopback names are different origins, and a token does not excuse a foreign page.
            (
                vec![host, ("origin", "http://localhost:4000")],
                Err("forbidden_origin"),
            ),
            (
                vec![host, ("origin", "null"), auth("Bearer t")],
                Err("forbidden_origin"),
            ),
            (
                vec![
                    host,
                    ("origin", "https://evil.example"),
                    ("sec-fetch-site", "same-origin"),
                ],
                Err("forbidden_origin"),
            ),
            (
                vec![host, ("sec-fetch-site", "cross-site"), auth("Bearer t")],
                Err("forbidden_origin"),
            ),
        ] {
            assert_eq!(check(Some("t"), &headers), expected, "{headers:?}");
        }
        // Without a token only that check is off.
        assert_eq!(check(None, &[host]), OK);
        for page in [
            ("origin", "https://evil.example"),
            ("sec-fetch-site", "cross-site"),
        ] {
            assert_eq!(check(None, &[host, page]), Err("forbidden_origin"));
        }
    }
}
