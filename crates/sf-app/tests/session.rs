use sf_app::{Profile, Session, SessionEvent};
use std::{
    io::{Read, Write},
    net::{TcpListener, UdpSocket},
    time::{Duration, Instant},
};

fn receive(session: &mut Session, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Some(SessionEvent::Sample(sample)) = session.poll(Duration::from_millis(50)).unwrap()
        {
            assert_eq!(sample.data.text(), expected);
            return;
        }
    }
    panic!("no message")
}

#[test]
fn tcp_profile_and_line_boundaries() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let profile = serde_json::json!({"transport":"tcp","target":server.local_addr().unwrap()});
    let mut session = serde_json::from_value::<Profile>(profile)
        .unwrap()
        .open()
        .unwrap();
    let (mut peer, _) = server.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    assert!(session.send("a\nb").is_err());
    assert_eq!(session.send("hello").unwrap(), 1);
    let mut bytes = [0; 6];
    peer.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"hello\n");
    peer.write_all("안녕\n".as_bytes()).unwrap();
    receive(&mut session, "안녕");
}

#[test]
fn udp_exchanges_messages_and_address_is_released_on_drop() {
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut session = Profile::Udp {
        bind: "127.0.0.1:0".into(),
        target: peer.local_addr().unwrap().to_string(),
        multicast: vec![],
        interface: None,
        broadcast: false,
    }
    .open()
    .unwrap();
    let local = session.local_addr().unwrap();
    session.send("test").unwrap();
    let mut bytes = [0; 8];
    let (n, source) = peer.recv_from(&mut bytes).unwrap();
    assert_eq!(&bytes[..n], b"test");
    assert_eq!(source, local);
    for n in 1..=3 {
        let text = n.to_string();
        peer.send_to(text.as_bytes(), local).unwrap();
        receive(&mut session, &text);
    }
    drop(session);
    UdpSocket::bind(local).unwrap();
}

#[test]
fn dds_profile_opens_builtin_rtps_and_validates_xml() {
    let missing = serde_json::json!({"transport":"dds","xml":"missing-does-not-exist.xml","participant":"App::Node","writer":"P::W","reader":"S::R"});
    assert!(serde_json::from_value::<Profile>(missing)
        .unwrap()
        .open()
        .is_err());

    let dir = std::env::temp_dir().join(format!("horai-app-dds-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let xml_path = dir.join("session_dds.xml");
    std::fs::write(
        &xml_path,
        r#"<dds><types><struct name="Ping"><member name="seq" type="uint32"/></struct></types></dds>"#,
    )
    .unwrap();

    let profile = serde_json::json!({
        "transport": "dds",
        "xml": xml_path.to_string_lossy(),
        "participant": "App::Node",
        "writer": "P::W",
        "reader": "S::R"
    });
    let mut session = serde_json::from_value::<Profile>(profile)
        .unwrap()
        .open()
        .expect("default RTPS DDS session should open without Connext SDK");
    assert_eq!(session.send(r#"{"seq":1}"#).unwrap(), 1);
    drop(session);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hex_parsing_accepts_common_spellings_and_rejects_garbage() {
    assert_eq!(sf_app::parse_hex("48 65 6c").unwrap(), b"Hel");
    assert_eq!(sf_app::parse_hex("0x48,0x65-6C").unwrap(), b"Hel");
    assert!(sf_app::parse_hex("").is_err());
    assert!(sf_app::parse_hex("123").is_err());
    assert!(sf_app::parse_hex("zz").is_err());
}

#[test]
fn udp_binary_payload_round_trips_with_size_and_hex() {
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut session = Profile::Udp {
        bind: "127.0.0.1:0".into(),
        target: peer.local_addr().unwrap().to_string(),
        multicast: vec![],
        interface: None,
        broadcast: false,
    }
    .open()
    .unwrap();
    session.send_bytes(&[0, 255, 16]).unwrap();
    let mut bytes = [0; 8];
    let (n, source) = peer.recv_from(&mut bytes).unwrap();
    assert_eq!(&bytes[..n], &[0, 255, 16]);
    peer.send_to(&[0xff, 0x00, 0x41], source).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Some(SessionEvent::Sample(sample)) = session.poll(Duration::from_millis(50)).unwrap()
        {
            assert_eq!(sample.data.bytes().len(), 3);
            assert_eq!(sample.data.hex(), "ff 00 41");
            return;
        }
    }
    panic!("no message");
}

#[test]
fn tcp_rejects_lf_inside_binary_payload() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let profile = serde_json::json!({"transport":"tcp","target":server.local_addr().unwrap()});
    let mut session = serde_json::from_value::<Profile>(profile)
        .unwrap()
        .open()
        .unwrap();
    let _peer = server.accept().unwrap();
    assert!(session.send_bytes(&[1, 10, 2]).is_err());
    assert!(session.send_bytes(&[1, 2]).is_ok());
}

#[test]
fn tcp_crlf_and_raw_framing_roundtrip() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let profile = serde_json::json!({"transport":"tcp","target":server.local_addr().unwrap(),"framing":"crlf"});
    let mut session = serde_json::from_value::<Profile>(profile)
        .unwrap()
        .open()
        .unwrap();
    let (mut peer, _) = server.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    session.send("ping").unwrap();
    let mut bytes = [0; 6];
    peer.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"ping\r\n");
    peer.write_all(b"pong\r\n").unwrap();
    receive(&mut session, "pong");
}

#[test]
fn udp_per_message_target_override() {
    let default_peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    let alt_peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    alt_peer
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut session = Profile::Udp {
        bind: "127.0.0.1:0".into(),
        target: default_peer.local_addr().unwrap().to_string(),
        multicast: vec![],
        interface: None,
        broadcast: false,
    }
    .open()
    .unwrap();
    let alt_addr = alt_peer.local_addr().unwrap().to_string();
    session.send_bytes_to(b"override", Some(&alt_addr)).unwrap();
    let mut buf = [0; 16];
    let (n, _) = alt_peer.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"override");
}

#[test]
fn tcp_binds_explicit_local_adapter_and_reports_local_addr() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let profile = serde_json::json!({
        "transport": "tcp",
        "target": server.local_addr().unwrap(),
        "bind": "127.0.0.1:0"
    });
    let session = serde_json::from_value::<Profile>(profile)
        .unwrap()
        .open()
        .unwrap();
    let local = session.local_addr().expect("tcp local_addr");
    assert_eq!(local.ip().to_string(), "127.0.0.1");
    assert_ne!(local.port(), 0);
}
