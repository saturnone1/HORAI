//! The HORAI server: a JSON and SSE API under `/api/v1`, and the browser UI built on it.

mod access;
mod api;
pub mod config;
mod error;
mod view;

pub use api::Api;

use access::Access;
use axum::{
    http::{header, Uri},
    middleware,
    response::Html,
    routing::get,
    Router,
};
use error::ApiError;
use std::net::SocketAddr;

const CSP: &str = "default-src 'self'; frame-ancestors 'none'; base-uri 'none'";

/// `address` is the one clients connect to; `token` is asked from callers without a browser.
pub fn app(address: SocketAddr, token: Option<String>, api: Api) -> Router {
    let access = Access::new(address, token);
    let file = |kind: &'static str, content: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, kind)], content) })
    };
    Router::new()
        .route(
            "/",
            get(|| async { ([(header::CONTENT_SECURITY_POLICY, CSP)], Html(view::page())) }),
        )
        .route("/style.css", file("text/css", include_str!("style.css")))
        .route(
            "/favicon.svg",
            file("image/svg+xml", include_str!("favicon.svg")),
        )
        .route(
            "/theme.js",
            file("text/javascript", include_str!("theme.js")),
        )
        .route(
            "/session.js",
            file("text/javascript", include_str!("session.js")),
        )
        .nest(
            "/api/v1",
            api::router(api).layer(middleware::from_fn_with_state(
                access.clone(),
                access::known_caller,
            )),
        )
        .fallback(|uri: Uri| async move { ApiError::not_found("page", uri.path()) })
        .layer(middleware::from_fn_with_state(access, access::local_host))
}
