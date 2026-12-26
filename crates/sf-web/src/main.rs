mod view;

use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use serde_json::{json, Value};
use sf_app::Profile;
use std::time::Duration;
use tokio::sync::mpsc;

const ADDRESS: &str = "127.0.0.1:3210";

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let app=Router::new()
        .route("/",get(|| async {(
            [(header::CONTENT_SECURITY_POLICY,"default-src 'self'; connect-src 'self' ws://127.0.0.1:3210; frame-ancestors 'none'; base-uri 'none'")],
            Html(view::page())
        )}))
        .route("/style.css",get(||async {([(header::CONTENT_TYPE,"text/css")],include_str!("style.css"))}))
        .route("/session.js",get(||async {([(header::CONTENT_TYPE,"text/javascript")],include_str!("session.js"))}))
        .route("/session",get(upgrade));
    let listener = tokio::net::TcpListener::bind(ADDRESS).await?;
    println!("Signal Forge http://{ADDRESS}");
    axum::serve(listener, app).await
}

fn allowed(headers: &HeaderMap) -> bool {
    headers
        .get(header::HOST)
        .is_some_and(|host| host == ADDRESS)
        && headers
            .get(header::ORIGIN)
            .is_some_and(|origin| origin == format!("http://{ADDRESS}").as_str())
}

async fn upgrade(headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if !allowed(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(65507).on_upgrade(serve_session)
}

// One socket owns one session. Closing the tab drops both channels.
async fn serve_session(mut socket: WebSocket) {
    let Some(Ok(Message::Text(first))) = socket.recv().await else {
        return;
    };
    let Ok(profile) = serde_json::from_str::<Profile>(&first) else {
        let _ = socket
            .send(Message::Text(json!({"error":"profile"}).to_string().into()))
            .await;
        return;
    };
    let (commands, rx) = mpsc::channel(8);
    let (tx, mut events) = mpsc::channel(16);
    tokio::task::spawn_blocking(move || {
        if let Err(reason) = run(profile, rx, &tx) {
            let _ = tx.blocking_send(json!({"error":reason}));
        }
    });
    loop {
        tokio::select! {
            incoming=socket.recv()=>match incoming {
                Some(Ok(Message::Text(text)))=>if commands.try_send(text.to_string()).is_err(){break},
                Some(Ok(Message::Ping(_) | Message::Pong(_)))=>{},
                _=>break
            },
            event=events.recv()=>{
                let Some(value)=event else{break};
                if socket.send(Message::Text(value.to_string().into())).await.is_err(){break}
            }
        }
    }
}

fn run(
    profile: Profile,
    mut commands: mpsc::Receiver<String>,
    events: &mpsc::Sender<Value>,
) -> Result<(), String> {
    // Only local, operator-provisioned XML files. No URLs, absolute paths or traversal.
    if let Profile::Dds { xml, .. } = &profile {
        if !xml.ends_with(".xml")
            || !xml
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            return Err("xml".into());
        }
    }
    let mut session = profile.open().map_err(|e| e.to_string())?;
    let emit = |value| events.blocking_send(value).map_err(|_| String::new());
    emit(json!({"ready":true,"local":session.local_addr()}))?;
    while !commands.is_closed() {
        if let Ok(text) = commands.try_recv() {
            emit(match session.send(&text) {
                Ok(count) => json!({"sent":count}),
                Err(e) => json!({"rejected":e.to_string()}),
            })?;
        }
        if let Some(sample) = session
            .poll(Duration::from_millis(20))
            .map_err(|e| e.to_string())?
        {
            emit(json!({"sample":sample}))?;
        }
    }
    Ok(())
}

#[test]
fn requires_local_origin_and_host() {
    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, ADDRESS.parse().unwrap());
    assert!(!allowed(&headers));
    headers.insert(header::ORIGIN, "https://example.org".parse().unwrap());
    assert!(!allowed(&headers));
    headers.insert(header::ORIGIN, format!("http://{ADDRESS}").parse().unwrap());
    assert!(allowed(&headers));
    headers.insert(header::HOST, "example.org".parse().unwrap());
    assert!(!allowed(&headers));
}
