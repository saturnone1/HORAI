use sf_app::{Profile, Session};
use std::{
    io::{Read, Write},
    net::{TcpListener, UdpSocket},
    time::{Duration, Instant},
};

fn receive(session: &mut Session, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Some(sample) = session.poll(Duration::from_millis(50)).unwrap() {
            assert_eq!(sample.text, expected);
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
fn udp_history_is_bounded_and_address_released_on_drop() {
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let mut session = Profile::Udp {
        bind: "127.0.0.1:0".parse().unwrap(),
        target: peer.local_addr().unwrap(),
    }
    .open()
    .unwrap();
    let local = session.local_addr().unwrap();
    session.send("test").unwrap();
    let mut bytes = [0; 8];
    let (n, source) = peer.recv_from(&mut bytes).unwrap();
    assert_eq!(&bytes[..n], b"test");
    assert_eq!(source, local);
    for n in 1..=52 {
        let text = n.to_string();
        peer.send_to(text.as_bytes(), local).unwrap();
        receive(&mut session, &text);
    }
    assert_eq!(session.history().len(), 50);
    assert_eq!(session.history().front().unwrap().sequence, 3);
    assert_eq!(session.history().back().unwrap().sequence, 52);
    drop(session);
    UdpSocket::bind(local).unwrap();
}

#[cfg(not(feature = "connext"))]
#[test]
fn dds_profile_requires_feature() {
    let profile = serde_json::json!({"transport":"dds","xml":"app.xml","participant":"App::Node","writer":"P::W","reader":"S::R"});
    let err = serde_json::from_value::<Profile>(profile)
        .unwrap()
        .open()
        .err()
        .unwrap();
    assert!(err.to_string().contains("connext"));
}
