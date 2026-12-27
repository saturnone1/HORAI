mod view;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, Request,
    },
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use serde_json::{json, Value};
use sf_app::{Profile, SessionEvent};
use std::time::Duration;
use tokio::sync::mpsc;

const ADDRESS: &str = "127.0.0.1:3210";
/// Largest accepted command JSON. The largest UDP payload (65,507 B) needs about 197 KB as
/// `"48 65 .."` and 393 KB as `"0x48, 0x65, .."`.
const MAX_COMMAND: usize = 512 * 1024;
/// Hard WebSocket limit. It is above `MAX_COMMAND` so an oversized command can be read and
/// rejected by name instead of dropping the connection.
const MAX_WS_MESSAGE: usize = 4 * 1024 * 1024;
/// Commands handled, and events forwarded, before the session loop looks at the other side.
const BATCH: usize = 64;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(ADDRESS).await?;
    println!("HORAI http://{ADDRESS}");
    axum::serve(listener, app()).await
}

fn app() -> Router {
    let api = Router::new()
        .route("/api/dds-xml", get(read_dds_xml))
        .route("/api/interfaces", get(list_interfaces))
        .route_layer(middleware::from_fn(require_local_host));
    Router::new()
        .route("/",get(|| async {(
            [(header::CONTENT_SECURITY_POLICY,"default-src 'self'; connect-src 'self' ws://127.0.0.1:3210; frame-ancestors 'none'; base-uri 'none'")],
            Html(view::page())
        )}))
        .route("/style.css",get(||async {([(header::CONTENT_TYPE,"text/css")],include_str!("style.css"))}))
        .route("/favicon.svg",get(||async {([(header::CONTENT_TYPE,"image/svg+xml")],include_str!("favicon.svg"))}))
        .route("/theme.js",get(||async {([(header::CONTENT_TYPE,"text/javascript")],include_str!("theme.js"))}))
        .route("/session.js",get(||async {([(header::CONTENT_TYPE,"text/javascript")],include_str!("session.js"))}))
        .route("/session",get(upgrade))
        .merge(api)
}

fn local_host(headers: &HeaderMap) -> bool {
    headers
        .get(header::HOST)
        .is_some_and(|host| host == ADDRESS)
}

/// Blocks DNS rebinding: a page on another name that resolves to loopback cannot read the API.
async fn require_local_host(request: Request, next: Next) -> Response {
    if !local_host(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    next.run(request).await
}

fn allowed(headers: &HeaderMap) -> bool {
    local_host(headers)
        && headers
            .get(header::ORIGIN)
            .is_some_and(|origin| origin == format!("http://{ADDRESS}").as_str())
}

async fn upgrade(headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if !allowed(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(MAX_WS_MESSAGE)
        .on_upgrade(serve_session)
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
    // A full command queue pauses reading (TCP backpressure) while events keep flowing;
    // awaiting the queue inside the read arm would deadlock once both channels are full.
    let mut waiting: Option<String> = None;
    loop {
        tokio::select! {
            slot=commands.reserve(),if waiting.is_some()=>{
                // Err: the session ended. Keep going so its last events are delivered.
                if let (Ok(slot),Some(text))=(slot,waiting.take()){slot.send(text)}
            },
            incoming=socket.recv(),if waiting.is_none()=>match incoming {
                Some(Ok(Message::Text(text)))=>waiting=Some(text.to_string()),
                Some(Ok(Message::Ping(_) | Message::Pong(_)))=>{},
                Some(Err(reason))=>{
                    // Beyond MAX_WS_MESSAGE the stream cannot be resumed: say why, then close.
                    let error=json!({"error":format!("websocket: {reason}")});
                    let _=socket.send(Message::Text(error.to_string().into())).await;
                    break
                },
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
        let mut wait = Duration::from_millis(20);
        for _ in 0..BATCH {
            let Ok(text) = commands.try_recv() else {
                break;
            };
            wait = Duration::ZERO;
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
        for _ in 0..BATCH {
            match session.poll(wait).map_err(|e| e.to_string())? {
                Some(SessionEvent::Sample(sample)) => emit(json!({"sample":sample}))?,
                Some(SessionEvent::Status(status)) => emit(json!({"status":status}))?,
                None => break,
            }
            wait = Duration::ZERO;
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
    if command.len() > MAX_COMMAND {
        return Err(format!(
            "command of {} bytes exceeds the {MAX_COMMAND} byte limit",
            command.len()
        ));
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

#[cfg(test)]
mod server_tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use std::{
        io::{Read, Write},
        net::{SocketAddr, TcpStream, UdpSocket},
    };
    use tokio_tungstenite::{
        tungstenite::{client::IntoClientRequest, Message as Frame},
        MaybeTlsStream, WebSocketStream,
    };

    type Client = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    async fn serve() -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app()).await });
        address
    }

    async fn next(client: &mut Client) -> Value {
        let frame = tokio::time::timeout(Duration::from_secs(10), client.next())
            .await
            .expect("no reply in time")
            .expect("session was dropped")
            .unwrap();
        serde_json::from_str(frame.to_text().unwrap()).unwrap()
    }

    /// Opens a UDP session towards `target` and waits until it is ready.
    async fn udp_session(target: SocketAddr) -> Client {
        let mut request = format!("ws://{}/session", serve().await)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert("host", ADDRESS.parse().unwrap());
        headers.insert("origin", format!("http://{ADDRESS}").parse().unwrap());
        let (mut client, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let profile = json!({"transport":"udp","bind":"127.0.0.1:0","target":target});
        client.send(Frame::text(profile.to_string())).await.unwrap();
        assert_eq!(next(&mut client).await["ready"], true);
        client
    }

    fn peer() -> UdpSocket {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        peer
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_burst_larger_than_every_queue_is_fully_processed() {
        const COUNT: u64 = 2000;
        let peer = peer();
        let mut client = udp_session(peer.local_addr().unwrap()).await;
        // Nothing is read until all commands are written, so both queues fill up.
        for n in 0..COUNT {
            client
                .feed(Frame::text(json!({"text":n.to_string()}).to_string()))
                .await
                .unwrap();
        }
        client.flush().await.unwrap();
        for n in 1..=COUNT {
            assert_eq!(next(&mut client).await["sent"], n);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_largest_datagram_can_be_sent_as_hex() {
        let peer = peer();
        let mut client = udp_session(peer.local_addr().unwrap()).await;
        let payload: Vec<u8> = (0..65_507u32).map(|n| n as u8).collect();
        for separator in [" ", ", 0x"] {
            let hex: Vec<String> = payload.iter().map(|b| format!("{b:02x}")).collect();
            client
                .send(Frame::text(json!({"hex":hex.join(separator)}).to_string()))
                .await
                .unwrap();
            assert_eq!(next(&mut client).await["size"], 65_507);
            let mut received = vec![0; 65_536];
            let (n, _) = peer.recv_from(&mut received).unwrap();
            assert_eq!(&received[..n], payload);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn oversized_input_is_rejected_and_the_session_survives() {
        let peer = peer();
        let mut client = udp_session(peer.local_addr().unwrap()).await;
        for (size, reason) in [(65_508, "65507"), (MAX_COMMAND, "limit")] {
            client
                .send(Frame::text(json!({"text":"x".repeat(size)}).to_string()))
                .await
                .unwrap();
            let reply = next(&mut client).await;
            assert!(
                reply["rejected"].as_str().unwrap().contains(reason),
                "{reply}"
            );
        }
        client.send(Frame::text(r#"{"text":"ok"}"#)).await.unwrap();
        assert_eq!(next(&mut client).await["sent"], 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn api_rejects_foreign_hosts() {
        let address = serve().await;
        let status = |path: &str, host: &str| {
            let mut stream = TcpStream::connect(address).unwrap();
            write!(
                stream,
                "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).unwrap();
            reply.split(' ').nth(1).unwrap().to_owned()
        };
        for path in ["/api/interfaces", "/api/dds-xml?file=missing.xml"] {
            assert_eq!(status(path, "evil.example"), "403", "{path}");
            assert_eq!(status(path, "evil.example:3210"), "403", "{path}");
        }
        assert_eq!(status("/api/interfaces", ADDRESS), "200");
        assert_eq!(status("/api/dds-xml?file=missing.xml", ADDRESS), "404");
    }
}
