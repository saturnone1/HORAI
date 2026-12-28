//! Who may call the server.
//!
//! * The `Host` must be a loopback name with the port of this server. That stops DNS rebinding.
//! * A browser page must come from this server. `Origin` shows that, and for the requests where
//!   browsers leave it out (same-origin GET), `Sec-Fetch-Site`; pages can set neither.
//! * Everything else, such as an agent or a script, needs the bearer token.
//! * A server that others can reach (another address than loopback, or extra `Host` names) trusts
//!   no such header, because any HTTP client can send them. Its page asks for the token once and
//!   exchanges it at `/api/v1/login` for a cookie. Without a token nobody gets in.
//!
//! On loopback, another program of the same machine can imitate a browser, so this separates web pages from
//! the server and is not a boundary between local users.

use crate::{config::new_token, error::ApiError};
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
    /// When the server is exposed beyond loopback, browser headers (`Origin` / `Sec-Fetch-Site`)
    /// are spoofable by any remote HTTP client and must never bypass Bearer authentication.
    remote_auth_required: bool,
    /// `None` lets callers without a browser in without a token, but only on loopback.
    token: Option<Arc<str>>,
    /// `name=value` of the cookie of pages that logged in. Not the token, and new with every
    /// start of the server.
    cookie: Option<Arc<str>>,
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
        let remote_auth_required =
            !address.ip().is_loopback() || allow_any_host || !extra_hosts.is_empty();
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
        // Cookies are shared by all ports of a host, so the name has to tell servers apart.
        let cookie = new_token()
            .ok()
            .map(|secret| format!("horai_session_{port}={secret}").into());
        Self {
            hosts: hosts.into(),
            allow_any_host,
            remote_auth_required,
            token: token
                .map(|token| token.trim().to_owned())
                .filter(|token| !token.is_empty())
                .map(Into::into),
            cookie,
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
                // Something in front of a server that others can reach may speak TLS.
                || (self.remote_auth_required
                    && origin.as_bytes() == format!("https://{host}").as_bytes());
            if !ok {
                return Err(foreign("Origin"));
            }
            if !self.remote_auth_required {
                return Ok(());
            }
        } else {
            match headers.get("sec-fetch-site").map(HeaderValue::as_bytes) {
                Some(b"same-origin") => {
                    if !self.remote_auth_required {
                        return Ok(());
                    }
                }
                // "none": typed into the address bar, not sent by a page.
                None | Some(b"none") => {}
                Some(_) => return Err(foreign("Sec-Fetch-Site")),
            }
        }
        let Some(token) = &self.token else {
            if !self.remote_auth_required {
                return Ok(());
            }
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "this server can be reached by others but has no token, so nobody may use it",
            )
            .field("Authorization"));
        };
        if self.has_cookie(headers) {
            return Ok(());
        }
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

impl Access {
    fn has_cookie(&self, headers: &HeaderMap) -> bool {
        let Some(cookie) = &self.cookie else {
            return false;
        };
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|line| line.to_str().ok())
            .flat_map(|line| line.split(';'))
            .any(|given| same(given.trim().as_bytes(), cookie.as_bytes()))
    }
}

/// For the page of a server that others can reach. [`known_caller`] has checked the token; the
/// cookie then stands for it, also where scripts cannot set headers (events and downloads).
pub async fn login(State(access): State<Access>) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let value = access.cookie.as_deref().and_then(|cookie| {
        HeaderValue::from_str(&format!("{cookie}; Path=/; HttpOnly; SameSite=Strict")).ok()
    });
    if let Some(value) = value {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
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

    #[test]
    fn remote_binding_never_bypasses_bearer_auth_via_browser_headers() {
        let check_remote = |addr: &str, extra: Vec<String>, headers: &[(&'static str, &str)]| {
            let access = Access::with_hosts(addr.parse().unwrap(), Some("secret".into()), extra);
            let map: HeaderMap = headers
                .iter()
                .map(|(n, v)| (header::HeaderName::from_static(n), v.parse().unwrap()))
                .collect();
            let host = access.check_host(&map).map_err(|e| e.code)?;
            access.check_caller(&map, host).map_err(|e| e.code)
        };
        let host = ("host", "horai.example:3210");
        // Spoofed Origin or Sec-Fetch-Site must NOT bypass Bearer auth on remote/wildcard bindings.
        for spoofed in [
            vec![host, ("sec-fetch-site", "same-origin")],
            vec![host, ("origin", "http://horai.example:3210")],
            vec![host, ("origin", "https://horai.example:3210")],
        ] {
            assert_eq!(
                check_remote("0.0.0.0:3210", vec!["*".into()], &spoofed),
                Err("unauthorized"),
                "{spoofed:?}"
            );
        }
        // Foreign Origin still returns 403 even with valid token.
        assert_eq!(
            check_remote(
                "0.0.0.0:3210",
                vec!["*".into()],
                &[
                    host,
                    ("origin", "https://evil.example"),
                    ("authorization", "Bearer secret"),
                ]
            ),
            Err("forbidden_origin")
        );
        // Valid Bearer token succeeds with or without same-origin headers.
        assert_eq!(
            check_remote(
                "0.0.0.0:3210",
                vec!["*".into()],
                &[
                    host,
                    ("sec-fetch-site", "same-origin"),
                    ("authorization", "Bearer secret"),
                ]
            ),
            Ok(())
        );
        assert_eq!(
            check_remote(
                "127.0.0.1:3210",
                vec!["horai.default.svc.cluster.local:3210".into()],
                &[
                    ("host", "horai.default.svc.cluster.local:3210"),
                    ("sec-fetch-site", "same-origin"),
                ]
            ),
            Err("unauthorized")
        );
        // Whoever switched the token off did not mean the whole network.
        for (addr, extra) in [
            ("0.0.0.0:3210", vec!["*".to_owned()]),
            ("127.0.0.1:3210", vec!["horai.example:3210".to_owned()]),
        ] {
            for token in [None, Some(" ".to_owned())] {
                let access = Access::with_hosts(addr.parse().unwrap(), token, extra.clone());
                let mut map = HeaderMap::new();
                map.insert(header::HOST, "horai.example:3210".parse().unwrap());
                map.insert(header::ORIGIN, "http://horai.example:3210".parse().unwrap());
                let result = access.check_caller(&map, "horai.example:3210");
                assert_eq!(result.map_err(|e| e.code), Err("unauthorized"));
            }
        }
    }

    #[test]
    fn a_named_host_may_be_behind_tls() {
        let named = Access::with_hosts(
            "127.0.0.1:3210".parse().unwrap(),
            Some("t".into()),
            vec!["horai.example".into()],
        );
        let check = |access: &Access, host: &str, origin: &str| {
            let mut map = HeaderMap::new();
            map.insert(header::ORIGIN, origin.parse().unwrap());
            map.insert(header::AUTHORIZATION, "Bearer t".parse().unwrap());
            access.check_caller(&map, host).map_err(|e| e.code)
        };
        let host = "horai.example";
        assert_eq!(check(&named, host, "https://horai.example"), Ok(()));
        let foreign = check(&named, host, "https://evil.example");
        assert_eq!(foreign, Err("forbidden_origin"));
        let local = Access::new("127.0.0.1:3210".parse().unwrap(), Some("t".into()));
        let foreign = check(&local, "127.0.0.1:3210", "https://127.0.0.1:3210");
        assert_eq!(foreign, Err("forbidden_origin"));
    }

    #[test]
    fn a_login_cookie_stands_for_the_token_but_not_for_another_page() {
        let access = Access::with_hosts(
            "0.0.0.0:3210".parse().unwrap(),
            Some("secret".into()),
            vec!["*".into()],
        );
        let host = "horai.example:3210";
        let check = |cookie: &str, more: Option<(header::HeaderName, &str)>| {
            let mut map = HeaderMap::new();
            map.insert(header::HOST, host.parse().unwrap());
            map.insert(header::COOKIE, cookie.parse().unwrap());
            if let Some((name, value)) = more {
                map.insert(name, value.parse().unwrap());
            }
            access.check_caller(&map, host).map_err(|e| e.code)
        };
        let good = access.cookie.as_deref().unwrap().to_owned();
        assert!(!good.contains("secret"));
        assert_eq!(check(&good, None), Ok(()));
        assert_eq!(check(&format!("a=b; {good}"), None), Ok(()));
        let evil = Some((header::ORIGIN, "http://evil.example"));
        assert_eq!(check(&good, evil), Err("forbidden_origin"));
        for bad in ["horai_session_3210=", "horai_session_3210=secret", "x"] {
            assert_eq!(check(bad, None), Err("unauthorized"), "{bad}");
        }
    }
}
