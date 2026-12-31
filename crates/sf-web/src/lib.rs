//! The HORAI server: a JSON and SSE API under `/api/v1`, and the browser UI built on it.

mod access;
mod api;
mod body;
pub mod config;
mod error;
mod view;

pub use api::Api;

use access::Access;
use axum::{
    http::{header, Uri},
    middleware,
    response::Html,
    routing::{get, post},
    Json, Router,
};
use config::Config;
use error::ApiError;
use serde_json::json;
use std::{io, net::SocketAddr, sync::OnceLock};

const CSP: &str = "default-src 'self'; frame-ancestors 'none'; base-uri 'none'";
const KO_JSON: &str = include_str!("ko.json");
const EN_JSON: &str = include_str!("en.json");

fn i18n_data_js() -> &'static str {
    static JS: OnceLock<String> = OnceLock::new();
    JS.get_or_init(|| format!("window.HORAI_DICTS={{ko:{KO_JSON},en:{EN_JSON}}};"))
}

/// Runs the server until the process ends. Prints its address first, then where the token is.
pub async fn serve(config: Config) -> io::Result<()> {
    let listener = tokio::net::TcpListener::bind(config.address).await?;
    let address = listener.local_addr()?;
    println!("HORAI http://{address}");
    println!("API token: {}", config.token_note);
    if !address.ip().is_loopback() || !config.allowed_hosts.is_empty() {
        println!("Others can reach this server: every client needs the token, also the browser UI");
    }
    let api = Api::with_paths(config.scenarios, config.environment);
    axum::serve(
        listener,
        app_with_hosts(address, config.token, config.allowed_hosts, api),
    )
    .await
}

/// `address` is the one clients connect to; `token` is asked from callers without a browser.
pub fn app(address: SocketAddr, token: Option<String>, api: Api) -> Router {
    app_with_hosts(address, token, Vec::new(), api)
}

/// Same as [`app`], with optional extra allowed `Host` headers (e.g. Docker / Kubernetes).
pub fn app_with_hosts(
    address: SocketAddr,
    token: Option<String>,
    allowed_hosts: Vec<String>,
    api: Api,
) -> Router {
    let access = Access::with_hosts(address, token, allowed_hosts);
    let health_api = api.clone();
    let file = |kind: &'static str, content: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, kind)], content) })
    };
    let bin = |kind: &'static str, content: &'static [u8]| {
        get(move || async move {
            (
                [
                    (header::CONTENT_TYPE, kind),
                    (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
                ],
                content,
            )
        })
    };
    let protected = Router::new()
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
            "/favicon.ico",
            bin("image/x-icon", include_bytes!("../brand/favicon.ico")),
        )
        .route(
            "/manifest.webmanifest",
            file(
                "application/manifest+json",
                include_str!("../brand/manifest.webmanifest"),
            ),
        )
        .route(
            "/brand/horai-mark-color.svg",
            file(
                "image/svg+xml",
                include_str!("../brand/horai-mark-color.svg"),
            ),
        )
        .route(
            "/brand/horai-mark-inverse.svg",
            file(
                "image/svg+xml",
                include_str!("../brand/horai-mark-inverse.svg"),
            ),
        )
        .route(
            "/brand/horai-mark-mono.svg",
            file(
                "image/svg+xml",
                include_str!("../brand/horai-mark-mono.svg"),
            ),
        )
        .route(
            "/brand/horai-lockup-light.svg",
            file(
                "image/svg+xml",
                include_str!("../brand/horai-lockup-light.svg"),
            ),
        )
        .route(
            "/brand/horai-lockup-dark.svg",
            file(
                "image/svg+xml",
                include_str!("../brand/horai-lockup-dark.svg"),
            ),
        )
        .route(
            "/brand/horai-icon-48.png",
            bin("image/png", include_bytes!("../brand/horai-icon-48.png")),
        )
        .route(
            "/brand/horai-icon-96.png",
            bin("image/png", include_bytes!("../brand/horai-icon-96.png")),
        )
        .route(
            "/brand/horai-icon-192.png",
            bin("image/png", include_bytes!("../brand/horai-icon-192.png")),
        )
        .route(
            "/brand/horai-icon-512.png",
            bin("image/png", include_bytes!("../brand/horai-icon-512.png")),
        )
        .route(
            "/brand/apple-touch-icon.png",
            bin("image/png", include_bytes!("../brand/apple-touch-icon.png")),
        )
        .route(
            "/brand/fonts/Pretendard-Regular.woff2",
            bin(
                "font/woff2",
                include_bytes!("../brand/fonts/Pretendard-Regular.woff2"),
            ),
        )
        .route(
            "/brand/fonts/Pretendard-Medium.woff2",
            bin(
                "font/woff2",
                include_bytes!("../brand/fonts/Pretendard-Medium.woff2"),
            ),
        )
        .route(
            "/brand/fonts/Pretendard-SemiBold.woff2",
            bin(
                "font/woff2",
                include_bytes!("../brand/fonts/Pretendard-SemiBold.woff2"),
            ),
        )
        .route(
            "/brand/fonts/Pretendard-Bold.woff2",
            bin(
                "font/woff2",
                include_bytes!("../brand/fonts/Pretendard-Bold.woff2"),
            ),
        )
        .route(
            "/brand/fonts/Montserrat-Regular.woff2",
            bin(
                "font/woff2",
                include_bytes!("../brand/fonts/Montserrat-Regular.woff2"),
            ),
        )
        .route(
            "/brand/fonts/Montserrat-SemiBold.woff2",
            bin(
                "font/woff2",
                include_bytes!("../brand/fonts/Montserrat-SemiBold.woff2"),
            ),
        )
        .route(
            "/brand/fonts/Montserrat-Bold.woff2",
            bin(
                "font/woff2",
                include_bytes!("../brand/fonts/Montserrat-Bold.woff2"),
            ),
        )
        .route(
            "/theme.js",
            file("text/javascript", include_str!("theme.js")),
        )
        .route("/i18n-data.js", file("text/javascript", i18n_data_js()))
        .route("/i18n.js", file("text/javascript", include_str!("i18n.js")))
        .route("/env.js", file("text/javascript", include_str!("env.js")))
        .route("/dds.js", file("text/javascript", include_str!("dds.js")))
        .route(
            "/samples.js",
            file("text/javascript", include_str!("samples.js")),
        )
        .route(
            "/tutorial.js",
            file("text/javascript", include_str!("tutorial.js")),
        )
        .route(
            "/session.js",
            file("text/javascript", include_str!("session.js")),
        )
        .nest(
            "/api/v1",
            api::router(api)
                .route("/login", post(access::login).with_state(access.clone()))
                .layer(middleware::from_fn_with_state(
                    access.clone(),
                    access::known_caller,
                )),
        )
        .fallback(|uri: Uri| async move { ApiError::not_found("page", uri.path()) })
        .layer(middleware::from_fn_with_state(access, access::local_host))
        .layer(middleware::from_fn(body::read_rest));

    // Unauthenticated health probe for Docker HEALTHCHECK and Kubernetes liveness/readiness.
    Router::new()
        .route(
            "/healthz",
            get(move || {
                let health_api = health_api.clone();
                async move {
                    Json(json!({
                        "status": "ok",
                        "version": env!("CARGO_PKG_VERSION"),
                        "environment": health_api.environment_summary(),
                    }))
                }
            }),
        )
        .merge(protected)
}
