//! Filter, dissector and DDS schema, as an agent would use them.

use serde_json::Value;
use sf_app::{
    dds_schema,
    dissect::{dissect, Dissection, Node, PayloadKind},
    filter::Filter,
    frame::{Direction, Frame},
    manager::{SendRequest, SessionManager},
    packet::Span,
    Profile, TcpFraming,
};
use sf_core::TransportKind;
use std::{net::UdpSocket, time::Duration};

fn frame(transport: TransportKind, dir: Direction, payload: &[u8]) -> Frame {
    let (src, dst) = ("10.0.0.1:5000", "10.0.0.2:9001");
    Frame {
        seq: 7,
        millis: 1000,
        transport,
        dir,
        src: src.parse().ok(),
        dst: dst.parse().ok(),
        peer: dst.into(),
        adapter: src.parse().ok(),
        framing: (transport == TransportKind::Tcp).then_some(TcpFraming::Lf),
        reason: None,
        dds: None,
        spans: vec![],
        data: payload.to_vec().into(),
    }
}

fn tcp(payload: &[u8]) -> Frame {
    frame(TransportKind::Tcp, Direction::Tx, payload)
}

#[test]
fn filters_match_like_the_ui() {
    let subject = tcp(b"Hello echo \xff\x00");
    for (expression, expected) in [
        ("", true),
        ("  ", true),
        ("tcp", true),
        ("udp", false),
        ("dds or tcp", true),
        ("tx && !rx", true),
        ("not tx", false),
        ("!!tcp", true),
        ("ip.addr == 10.0.0.2", true),
        ("ip.src == 10.0.0.2", false),
        ("ip.dst==10.0.0.2", true),
        ("ip.addr != 10.0.0.2", true), // the source differs
        ("!(ip.addr == 10.0.0.2)", false),
        ("tcp.port == 9001", true),
        ("udp.port == 9001", false),
        ("udp.port", false),
        ("port == 5000 and port == 9001", true),
        ("frame.len > 12", true),
        ("frame.len >= 13 && frame.len <= 0xd", true),
        ("frame.len < 13", false),
        ("frame.len != 13", false),
        ("frame.number == 7", true),
        ("payload contains \"ECHO\"", true),
        ("info contains 'lo e'", true),
        ("payload contains \"a \\\" b\"", false),
        ("hex contains \"ff 00\"", true),
        ("hex contains FF00", true),
        ("hex contains 0f", false), // never across byte borders
        ("hex contains \"6c 6c 6\"", true),
        ("adapter == 10.0.0.1", true),
        // && binds tighter than ||
        ("tcp || udp && rx", true),
        ("(tcp || udp) && rx", false),
        ("TCP AND Frame.Len > 1", true),
        // plain keywords
        ("hello", true),
        ("10.0.0.2:9001", true),
        ("65 6c", true),
        ("missing", false),
    ] {
        let filter = Filter::parse(expression).unwrap_or_else(|e| panic!("{expression}: {e}"));
        assert_eq!(filter.matches(&subject), expected, "{expression}");
    }
}

#[test]
fn filter_errors_point_at_the_problem() {
    for (expression, position, length) in [
        ("tcp &&", 6, 0),
        ("tcp && ", 6, 0),
        ("(tcp", 4, 0),
        ("tcp)", 3, 1),
        ("tcp udp", 4, 3),
        ("ip.addr =", 8, 1),
        ("tcp & udp", 4, 1),
        ("tcp | udp", 4, 1),
        ("ip.addr ==", 10, 0),
        ("ip.addr == &&", 11, 2),
        ("한글 && foo.bar == 1", 0, 2),
        ("tcp && foo.bar == 1", 7, 7),
        ("payload contains \"abc", 17, 4),
        ("frame.len > abc", 12, 3),
        ("tcp == 1", 0, 3),
        ("&& tcp", 0, 2),
    ] {
        let error = Filter::parse(expression).expect_err(expression);
        assert_eq!(
            (error.position, error.length),
            (position, length),
            "{expression}: {error}"
        );
        assert!(!error.message.is_empty());
    }
    for deep in ["(".repeat(100_000), "!".repeat(100_000)] {
        assert!(Filter::parse(&deep).is_err());
    }
    let error = serde_json::to_value(Filter::parse("tcp &&").unwrap_err()).unwrap();
    assert_eq!(error["position"], 6);
}

/// Every byte range must lie in the data and inside its parent.
fn check_ranges(nodes: &[Node], start: usize, end: usize) {
    for node in nodes {
        let (from, to) = node
            .range
            .map_or((start, end), |r| (r.offset, r.offset + r.len));
        assert!(start <= from && from <= to && to <= end, "{node:?}");
        check_ranges(&node.children, from, to);
    }
}

fn dissected(frame: &Frame) -> Dissection {
    let dissection = dissect(frame);
    check_ranges(&dissection.layers, 0, dissection.data.bytes().len());
    let payload = dissection.payload;
    assert_eq!(
        &dissection.data.bytes()[payload.offset..payload.offset + payload.len],
        frame.data.bytes()
    );
    dissection
}

fn slice<'a>(dissection: &'a Dissection, node: &Node) -> &'a [u8] {
    let range = node.range.unwrap();
    &dissection.data.bytes()[range.offset..range.offset + range.len]
}

#[test]
fn reconstructed_headers_are_marked_synthetic() {
    let udp = dissected(&frame(TransportKind::Udp, Direction::Rx, b"hi"));
    assert!(udp.synthetic && udp.notes.iter().any(|n| n.contains("합성 헤더")));
    let names: Vec<_> = udp.layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Frame", "Endpoint", "UDP", "Payload"]);
    let flags: Vec<_> = udp.layers.iter().map(|l| l.synthetic).collect();
    assert_eq!(flags, [true, true, true, false]);
    let source = &udp.layers[1].children[2];
    assert_eq!(
        (source.name.as_str(), slice(&udp, source)),
        ("Source IP", &[10, 0, 0, 1][..])
    );
    let port = &udp.layers[2].children[1];
    assert_eq!(slice(&udp, port), 9001u16.to_be_bytes());
    assert_eq!(slice(&udp, &udp.layers[2].children[2]), [0, 10]);

    assert_eq!(dissected(&tcp(b"hi")).payload.offset, 40);

    let mut v6 = tcp(b"hi");
    v6.src = "[::1]:1".parse().ok();
    v6.dst = "[::1]:2".parse().ok();
    assert_eq!(dissected(&v6).payload.offset, 60);

    // Nothing is made up when the addresses are unknown.
    let mut dds = frame(TransportKind::Dds, Direction::Rx, br#"{"a":1}"#);
    (dds.src, dds.dst) = (None, None);
    let dds = dissected(&dds);
    assert!(!dds.synthetic && dds.layers.iter().all(|l| !l.synthetic));
    assert_eq!((dds.layers.len(), dds.payload.offset), (2, 0));
}

#[test]
fn json_fields_have_exact_ranges() {
    let text =
        r#" {"id": 7, "tr\"k": {"id": [1, {"x": null}]}, "s":"안}\\", "e": {}, "id": -1.5e3 } "#;
    let subject = tcp(text.as_bytes());
    let result = dissected(&subject);
    assert_eq!(result.payload_kind, PayloadKind::Json);
    let fields = &result.layers.last().unwrap().children;
    let shown: Vec<_> = fields
        .iter()
        .map(|n| (n.name.as_str(), n.value.as_deref()))
        .collect();
    assert_eq!(
        shown,
        [
            ("id", Some("7")),
            ("tr\"k", None),
            ("s", Some("안}\\")),
            ("e", None),
            ("id", Some("-1.5e3")),
        ]
    );
    // The nested and the repeated "id" are told apart.
    assert_eq!(slice(&result, &fields[0]), br#""id": 7"#);
    assert_eq!(
        slice(&result, &fields[1].children[0]),
        br#""id": [1, {"x": null}]"#
    );
    assert_eq!(
        slice(&result, &fields[1].children[0].children[1].children[0]),
        br#""x": null"#
    );
    assert_eq!(slice(&result, &fields[4]), br#""id": -1.5e3"#);
}

#[test]
fn other_payloads_are_classified() {
    let kind = |payload: &[u8]| dissected(&tcp(payload)).payload_kind;
    assert_eq!(kind(b""), PayloadKind::Empty);
    assert_eq!(kind("안녕\r\n".as_bytes()), PayloadKind::Text);
    assert_eq!(kind(b"{not json}"), PayloadKind::Text);
    assert_eq!(kind(b"42"), PayloadKind::Text);
    assert_eq!(kind(b"\x02A\x03"), PayloadKind::Binary);
    assert_eq!(kind(b"\xff\xfe"), PayloadKind::Binary);

    let mut packet = tcp(b"\x02AB");
    packet.spans = vec![
        Span {
            name: "STX".into(),
            offset: 0,
            len: 1,
        },
        Span {
            name: "Body".into(),
            offset: 1,
            len: 2,
        },
    ];
    let result = dissected(&packet);
    assert_eq!(result.payload_kind, PayloadKind::Packet);
    assert_eq!(slice(&result, &result.layers[3].children[1]), b"AB");

    // Hostile sizes stay bounded.
    let huge = format!("[{}0]", "0,".repeat(30_000));
    let fields = &dissected(&tcp(huge.as_bytes())).layers[3].children;
    assert_eq!(fields.len(), 2001);
    dissected(&tcp(&[b'x'; 70_000]));
    assert_eq!(kind("[".repeat(60_000).as_bytes()), PayloadKind::Text);
}

#[test]
fn a_live_session_can_be_filtered_and_dissected() {
    let manager = SessionManager::default();
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    let session = manager
        .open(Profile::Udp {
            bind: "127.0.0.1:0".into(),
            target: peer.local_addr().unwrap().to_string(),
            multicast: vec![],
            interface: None,
            broadcast: false,
        })
        .unwrap();
    let submit = |json: &str| {
        let request: SendRequest = serde_json::from_str(json).unwrap();
        session.try_submit(request).unwrap().blocking_wait()
    };
    let packet = r#"{"blocks":[{"kind":"ctrl","ctrl":"STX"},{"kind":"str","val":"A","label":"Body"}],"checksum":"xor"}"#;
    submit(packet).unwrap();
    submit(r#"{"hex":"zz"}"#).unwrap_err();
    peer.send_to(b"answer", session.local_addr().unwrap())
        .unwrap();
    session.wait(2, 1, Duration::from_secs(5));

    let find = |expression: &str| -> Vec<u64> {
        let filter = Filter::parse(expression).unwrap();
        let page = session.frames(0, 10, &filter);
        page.frames.iter().map(|f| f.seq).collect()
    };
    assert_eq!(find(""), [1, 2, 3]);
    assert_eq!(find("err"), [2]);
    assert_eq!(find("rx && payload contains answer"), [3]);
    let port = session.local_addr().unwrap().port();
    assert_eq!(find(&format!("udp.port == {port} && !err")), [1, 3]);

    let first = session.frames(0, 1, &Filter::all());
    let second = session.frames(first.cursor, 1, &Filter::all());
    assert_eq!((first.cursor, second.frames[0].seq), (1, 2));

    let result: Value = serde_json::to_value(dissect(&session.frame(1).unwrap())).unwrap();
    assert_eq!(result["payload_kind"], "packet");
    assert_eq!(
        result["hex"].as_str().unwrap().split(' ').next_back(),
        Some("43")
    );
    let parts = result["layers"][3]["children"].as_array().unwrap();
    let names: Vec<_> = parts.iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["CTRL", "Body", "XOR (BCC)"]);
    assert!(session.frame(0).is_none() && session.frame(99).is_none());
}

const XML: &str = r#"<dds><types>
  <module name="M">
    <enum name="Force"><enumerator name="Friend" value="1"/><enumerator name="Hostile" value="2"/></enum>
    <struct name="Pos"><member name="x" type="float64"/></struct>
    <struct name="Track">
      <member name="id" type="uint16"/><member name="ok" type="boolean"/>
      <member name="force" type="nonBasic" nonBasicTypeName="M::Force"/>
      <member name="pos" type="nonBasic" nonBasicTypeName="Pos"/>
      <member name="tags" type="string" sequenceMaxLength="4"/>
      <member name="raw" type="byte" arrayDimensions="3"/>
      <member name="gone" type="nonBasic" nonBasicTypeName="Nope"/>
    </struct>
    <struct name="Loop"><member name="a" type="nonBasic" nonBasicTypeName="Loop"/><member name="b" type="nonBasic" nonBasicTypeName="Loop"/></struct>
  </module></types>
  <qos_library name="L"><qos_profile name="Fast"><datawriter_qos><reliability><kind>BEST_EFFORT_RELIABILITY_QOS</kind></reliability></datawriter_qos></qos_profile></qos_library>
  <domain_library name="D"><domain name="Dom" domain_id="5"><topic name="Tracks" register_type_ref="M::Track"/></domain></domain_library>
  <domain_participant_library name="P"><domain_participant name="Node" domain_ref="D::Dom">
    <publisher name="Pub"><data_writer name="W" topic_ref="Tracks"/></publisher>
    <subscriber name="Sub"><data_reader name="R" topic_ref="Tracks"/></subscriber>
  </domain_participant></domain_participant_library></dds>"#;

#[test]
fn dds_xml_becomes_a_structured_schema() {
    let schema = dds_schema::parse(XML, "inline").unwrap();
    let json = serde_json::to_value(&schema).unwrap();
    assert_eq!(
        (&json["source"], &json["domain_id"]),
        (&"inline".into(), &5.into())
    );
    let names: Vec<_> = schema.types.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        ["M::Loop", "M::Pos", "M::Track"],
        "aliases are not repeated"
    );
    let track = &json["types"][2];
    let kinds: Vec<_> = track["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (f["kind"].as_str().unwrap(), f["type"].as_str().unwrap()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("basic", "uint16"),
            ("basic", "boolean"),
            ("enum", "M::Force"),
            ("struct", "M::Pos"),
            ("basic", "string"),
            ("basic", "byte"),
            ("unresolved", "Nope"),
        ]
    );
    assert_eq!(
        track["sample"],
        serde_json::json!({"id":0,"ok":false,"force":"Friend","pos":{"x":0.0},"tags":[],"raw":[0,0,0],"gone":null})
    );
    assert_eq!(json["enums"][0]["values"][1]["value"], 2);
    assert_eq!(
        json["topics"][0],
        serde_json::json!({"name":"Tracks","type":"M::Track"})
    );
    assert_eq!(json["writers"][0]["name"], "Pub::W");
    assert!(json.get("resolved_writer").is_none());
    let bound = dds_schema::parse_for_writer(XML, "inline", None, Some("Pub::W")).unwrap();
    assert_eq!(bound.resolved_writer.as_ref(), bound.writers.first());
    assert_eq!(json["readers"][0]["type"], "M::Track");
    assert_eq!(json["qos_profiles"][0]["reliability"], "best_effort");
    assert!(dds_schema::parse("<dds>", "broken").is_err());
}

#[test]
fn dds_files_are_named_not_addressed() {
    for name in [
        "../secret.xml",
        "C:\\x.xml",
        "/etc/a.xml",
        "http://h/a.xml",
        "a.txt",
        "",
    ] {
        assert!(!dds_schema::valid_file_name(name), "{name}");
        assert!(dds_schema::load(name).is_err());
    }
    assert!(dds_schema::valid_file_name("robot_topics.xml"));
    let missing = dds_schema::load("no-such-file.xml").unwrap_err();
    assert!(missing.to_string().contains("not found"), "{missing}");
}

#[test]
fn the_schema_preview_binds_the_writer_of_the_chosen_participant() {
    const TWINS: &str = r#"<dds><types><struct name="A"/><struct name="B"/></types>
        <domain_participant_library name="L">
          <domain_participant name="A" domain_id="1"><publisher name="P"><data_writer name="W" topic_ref="A"/></publisher></domain_participant>
          <domain_participant name="B" domain_id="2"><publisher name="P"><data_writer name="W" topic_ref="B"/></publisher></domain_participant>
        </domain_participant_library></dds>"#;
    let preview =
        |participant| dds_schema::parse_for_writer(TWINS, "x.xml", Some(participant), Some("P::W"));
    for (participant, domain, name) in [("L::A", 1, "A"), ("L::B", 2, "B")] {
        let info = preview(participant).unwrap();
        assert_eq!(info.domain_id, domain);
        assert_eq!(info.resolved_writer.unwrap().type_name, name);
    }
    let error = preview("L::C").unwrap_err().to_string();
    assert!(error.contains("it has: L::A, L::B"), "{error}");
}
