mod view;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query,
    },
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
        .route("/favicon.svg",get(||async {([(header::CONTENT_TYPE,"image/svg+xml")],include_str!("favicon.svg"))}))
        .route("/theme.js",get(||async {([(header::CONTENT_TYPE,"text/javascript")],include_str!("theme.js"))}))
        .route("/session.js",get(||async {([(header::CONTENT_TYPE,"text/javascript")],include_str!("session.js"))}))
        .route("/api/dds-xml",get(read_dds_xml))
        .route("/api/interfaces",get(list_interfaces))
        .route("/session",get(upgrade));
    let listener = tokio::net::TcpListener::bind(ADDRESS).await?;
    println!("HORAI http://{ADDRESS}");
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
    let (commands, rx) = mpsc::channel(64);
    let (tx, mut events) = mpsc::channel(256);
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
        while let Ok(text) = commands.try_recv() {
            let sent = command_parts(&text).and_then(|(bytes, to)| {
                session
                    .send_bytes_to(&bytes, to.as_deref())
                    .map(|count| (count, bytes.len(), to))
                    .map_err(|e| e.to_string())
            });
            emit(match sent {
                Ok((count, size, to)) => json!({"sent":count,"size":size,"to":to}),
                Err(reason) => json!({"rejected":reason}),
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

/// A command is `{"text": "..."}` or `{"hex": "48 65"}`, with optional `"to": "ip:port"`.
fn command_parts(command: &str) -> Result<(Vec<u8>, Option<String>), String> {
    #[derive(serde::Deserialize)]
    struct Command {
        text: Option<String>,
        hex: Option<String>,
        to: Option<String>,
    }
    let command: Command = serde_json::from_str(command).map_err(|e| e.to_string())?;
    let to = command.to.filter(|s| !s.trim().is_empty());
    let bytes = match (command.text, command.hex) {
        (Some(text), None) => Ok(text.into_bytes()),
        (None, Some(hex)) => sf_app::parse_hex(&hex).map_err(|e| e.to_string()),
        _ => Err("command".into()),
    }?;
    Ok((bytes, to))
}

#[derive(serde::Deserialize)]
struct XmlQuery {
    file: String,
}

fn valid_xml_name(name: &str) -> bool {
    name.ends_with(".xml")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

async fn read_dds_xml(Query(q): Query<XmlQuery>) -> Response {
    if !valid_xml_name(&q.file) {
        return (StatusCode::BAD_REQUEST, "invalid xml filename").into_response();
    }
    let candidates = [
        std::path::PathBuf::from(&q.file),
        std::path::PathBuf::from("legacy/samples/dds").join(&q.file),
    ];
    for path in candidates {
        if let Ok(content) = std::fs::read_to_string(&path) {
            return (
                [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
                content,
            )
                .into_response();
        }
    }
    (StatusCode::NOT_FOUND, "xml not found").into_response()
}

async fn list_interfaces() -> impl IntoResponse {
    axum::Json(sf_app::packet::list_interfaces())
}

#[test]
fn commands_carry_text_or_hex_but_not_both() {
    assert_eq!(
        command_parts(r#"{"text":"안"}"#).unwrap().0,
        "안".as_bytes()
    );
    assert_eq!(
        command_parts(r#"{"hex":"00 ff","to":"127.0.0.1:9002"}"#).unwrap(),
        (vec![0, 255], Some("127.0.0.1:9002".into()))
    );
    assert!(command_parts(r#"{"hex":"0"}"#).is_err());
    assert!(command_parts(r#"{"text":"a","hex":"00"}"#).is_err());
    assert!(command_parts("raw").is_err());
}

#[test]
fn page_renders_without_panicking() {
    let html = view::page();
    assert!(html.contains("HORAI"));
    assert!(html.contains("/favicon.svg"));
    assert!(html.contains("scenario-pane"));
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
