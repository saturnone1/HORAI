mod view;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, Request, State,
    },
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use serde_json::{json, Value};
use sf_app::{
    manager::{Page, RecordBody, SendError, SendRequest, SessionHandle, SessionManager, Ticket},
    Profile, Sample,
};
use std::{collections::VecDeque, future::Future, pin::Pin, sync::Arc};

const ADDRESS: &str = "127.0.0.1:3210";
/// Largest accepted command JSON. The largest UDP payload (65,507 B) needs about 197 KB as
/// `"48 65 .."` and 393 KB as `"0x48, 0x65, .."`.
const MAX_COMMAND: usize = 512 * 1024;
/// Hard WebSocket limit. It is above `MAX_COMMAND` so an oversized command can be read and
/// rejected by name instead of dropping the connection.
const MAX_WS_MESSAGE: usize = 4 * 1024 * 1024;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(ADDRESS).await?;
    println!("HORAI http://{ADDRESS}");
    axum::serve(listener, app(Arc::default())).await
}

fn app(manager: Arc<SessionManager>) -> Router {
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
        .with_state(manager)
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

async fn upgrade(
    State(manager): State<Arc<SessionManager>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !allowed(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    ws.max_message_size(MAX_WS_MESSAGE)
        .on_upgrade(move |socket| serve_session(socket, manager))
}

async fn reply(socket: &mut WebSocket, value: Value) -> Result<(), axum::Error> {
    socket.send(Message::Text(value.to_string().into())).await
}

// This socket opens one managed session and closes it when the tab goes away.
async fn serve_session(mut socket: WebSocket, manager: Arc<SessionManager>) {
    let Some(Ok(Message::Text(first))) = socket.recv().await else {
        return;
    };
    let Ok(profile) = serde_json::from_str::<Profile>(&first) else {
        let _ = reply(&mut socket, json!({"error":"profile"})).await;
        return;
    };
    let owner = manager.clone();
    let opened = tokio::task::spawn_blocking(move || {
        // Only local, operator-provisioned XML files. No URLs, absolute paths or traversal.
        match &profile {
            Profile::Dds { xml, .. } if !valid_xml_name(xml) => Err("xml".to_owned()),
            _ => owner.open(profile).map_err(|e| e.to_string()),
        }
    })
    .await;
    let session = match opened {
        Ok(Ok(session)) => session,
        Ok(Err(reason)) => {
            let _ = reply(&mut socket, json!({"error":reason})).await;
            return;
        }
        Err(_) => return,
    };
    let _ = relay(&mut socket, &session).await;
    drop(socket);
    let closed = tokio::task::spawn_blocking(move || manager.close(session.id().as_str())).await;
    if let Ok(Err(reason)) = closed {
        eprintln!("{reason}");
    }
}

type Submitting = Pin<Box<dyn Future<Output = Result<Ticket, SendError>> + Send>>;

/// A command of this socket whose answer is still due. Answers keep the order of the commands
/// because clients without `req_id` match them by position.
enum Due {
    Outcome(Ticket),
    Refused(String),
}

async fn relay(socket: &mut WebSocket, session: &SessionHandle) -> Result<(), axum::Error> {
    let mut events = session.subscribe(0);
    let mut due: VecDeque<Due> = VecDeque::new();
    // While the command queue is full nothing more is read (TCP backpressure), but events keep
    // flowing; waiting inside the read arm would stall them.
    let mut submitting: Option<Submitting> = None;
    reply(
        socket,
        json!({"ready":true,"local":session.local_addr(),"session":session.id()}),
    )
    .await?;
    loop {
        tokio::select! {
            ticket = async { submitting.as_mut().expect("guarded").await }, if submitting.is_some() => {
                submitting = None;
                match ticket {
                    Ok(ticket) => due.push_back(Due::Outcome(ticket)),
                    // The closing record is on its way.
                    Err(SendError::Closed) => {}
                    Err(reason) => due.push_back(Due::Refused(reason.to_string())),
                }
            },
            incoming = socket.recv(), if submitting.is_none() => match incoming {
                Some(Ok(Message::Text(text))) => match parse_command(&text) {
                    Ok(request) => {
                        let session = session.clone();
                        submitting = Some(Box::pin(async move { session.submit(request).await }));
                    }
                    Err(reason) => due.push_back(Due::Refused(reason)),
                },
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Err(reason)) => {
                    // Beyond MAX_WS_MESSAGE the stream cannot be resumed: say why, then close.
                    return reply(socket, json!({"error":format!("websocket: {reason}")})).await;
                }
                _ => return Ok(()),
            },
            page = events.next() => {
                let Some(page) = page else { return Ok(()) };
                forward(socket, page, &mut due).await?;
            }
        }
        refuse(socket, &mut due).await?;
    }
}

/// Answers refused commands once every earlier command has been answered.
async fn refuse(socket: &mut WebSocket, due: &mut VecDeque<Due>) -> Result<(), axum::Error> {
    while let Some(Due::Refused(reason)) = due.front() {
        reply(socket, json!({"rejected":reason})).await?;
        due.pop_front();
    }
    Ok(())
}

async fn forward(
    socket: &mut WebSocket,
    page: Page,
    due: &mut VecDeque<Due>,
) -> Result<(), axum::Error> {
    if page.missed > 0 {
        let detail = format!("{} events were dropped before they were read", page.missed);
        reply(
            socket,
            json!({"status":{"state":"warning","detail":detail}}),
        )
        .await?;
        let first = page.records.first().map_or(u64::MAX, |r| r.seq);
        answer_evicted(socket, first, due).await?;
    }
    for record in &page.records {
        let value = match &record.body {
            RecordBody::Rx {
                count,
                source,
                data,
            } => json!({"sample":Sample {
                sequence: *count,
                millis: record.millis,
                source: source.clone(),
                data: data.clone(),
            }}),
            RecordBody::Status { status } => json!({"status":status}),
            RecordBody::Closed {
                reason: Some(reason),
            } => json!({"error":reason}),
            RecordBody::Closed { reason: None } => continue,
            RecordBody::Tx {
                req_id,
                count,
                to,
                data,
            } => {
                if !answers(req_id, due) {
                    continue;
                }
                json!({"sent":count,"size":data.bytes().len(),"to":to,"req_id":req_id})
            }
            RecordBody::Rejected { req_id, reason } => {
                if !answers(req_id, due) {
                    continue;
                }
                json!({"rejected":reason,"req_id":req_id})
            }
        };
        reply(socket, value).await?;
        refuse(socket, due).await?;
    }
    Ok(())
}

/// Whether the outcome of `req_id` is the next one due. Commands of other clients of the session
/// are not: this protocol has no message for them.
fn answers(req_id: &str, due: &mut VecDeque<Due>) -> bool {
    let next = matches!(due.front(), Some(Due::Outcome(ticket)) if ticket.req_id() == req_id);
    if next {
        due.pop_front();
    }
    next
}

/// Answers commands whose records were evicted before this socket read them.
async fn answer_evicted(
    socket: &mut WebSocket,
    first_seq: u64,
    due: &mut VecDeque<Due>,
) -> Result<(), axum::Error> {
    loop {
        refuse(socket, due).await?;
        let Some(Due::Outcome(ticket)) = due.front_mut() else {
            return Ok(());
        };
        let value = match ticket.peek() {
            Some(Ok(ack)) if ack.seq < first_seq => {
                json!({"sent":ack.count,"size":ack.size,"to":ack.to,"req_id":ack.req_id})
            }
            Some(Err(SendError::Rejected { seq, reason })) if *seq < first_seq => {
                json!({"rejected":reason})
            }
            _ => return Ok(()),
        };
        due.pop_front();
        reply(socket, value).await?;
    }
}

fn parse_command(command: &str) -> Result<SendRequest, String> {
    if command.len() > MAX_COMMAND {
        return Err(format!(
            "command of {} bytes exceeds the {MAX_COMMAND} byte limit",
            command.len()
        ));
    }
    serde_json::from_str(command).map_err(|e| e.to_string())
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
        time::Duration,
    };
    use tokio_tungstenite::{
        tungstenite::{client::IntoClientRequest, Message as Frame},
        MaybeTlsStream, WebSocketStream,
    };

    type Client = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    async fn serve(manager: Arc<SessionManager>) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app(manager)).await });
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
        managed_session(target, Arc::default()).await
    }

    async fn managed_session(target: SocketAddr, manager: Arc<SessionManager>) -> Client {
        let mut request = format!("ws://{}/session", serve(manager).await)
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
    async fn another_client_can_share_the_browser_session() {
        let peer = peer();
        let manager = Arc::new(SessionManager::default());
        let mut browser = managed_session(peer.local_addr().unwrap(), manager.clone()).await;
        let id = manager.list()[0].id.clone();
        let agent = manager.get(id.as_str()).unwrap();

        // The agent's send must not be taken for the answer to the browser's command.
        let ticket = agent.submit(SendRequest::text("agent")).await.unwrap();
        assert_eq!(ticket.wait().await.unwrap().seq, 1);
        for command in [
            r#"{"text":"browser","req_id":"b1"}"#,
            "not json",
            r#"{"hex":"0","req_id":"b2"}"#,
            r#"{"text":"end"}"#,
        ] {
            browser.send(Frame::text(command)).await.unwrap();
        }
        let sent = next(&mut browser).await;
        assert_eq!((&sent["sent"], &sent["req_id"]), (&json!(2), &json!("b1")));
        assert!(next(&mut browser).await["rejected"].is_string());
        assert_eq!(next(&mut browser).await["req_id"], "b2");
        assert_eq!(next(&mut browser).await["sent"], 3);

        // The agent sees everything, and the session goes away with the tab.
        let mut subscription = agent.subscribe(0);
        browser.close(None).await.unwrap();
        let mut kinds = vec![];
        while let Some(page) = subscription.next().await {
            for record in page.records {
                kinds.push(serde_json::to_value(&*record).unwrap()["type"].clone());
            }
        }
        assert_eq!(kinds, ["tx", "tx", "rejected", "tx", "closed"]);
        for _ in 0..100 {
            if manager.list().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("session was not removed");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_command_is_answered_even_if_its_record_was_evicted() {
        let peer = peer();
        let manager = Arc::new(SessionManager::new(sf_app::manager::ManagerConfig {
            max_records: 4,
            ..Default::default()
        }));
        let mut client = managed_session(peer.local_addr().unwrap(), manager).await;
        for n in 0..500 {
            client
                .feed(Frame::text(json!({"text":n.to_string()}).to_string()))
                .await
                .unwrap();
        }
        client.flush().await.unwrap();
        let mut answered = 0;
        while answered < 500 {
            let value = next(&mut client).await;
            if !value["status"].is_object() {
                answered += 1;
                assert_eq!(value["sent"], answered);
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn api_rejects_foreign_hosts() {
        let address = serve(Arc::default()).await;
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
