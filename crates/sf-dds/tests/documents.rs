//! Reading QoS and topic documents, and sessions prepared from them.

use sf_core::{Event, Message, Payload, Side, Status, Transport};
use sf_dds::documents::{Catalog, Document, QosOrigin, Severity, TopicRequest};
use sf_dds::rtps::{RtpsTransport, TopicsConfig};
use sf_dds::xml_schema::{DurabilityKind, HistoryKind, ReliabilityKind};
use std::time::{Duration, Instant};

const ROBOT_TOPICS: &str = include_str!("../../../docs/samples/robot_topics.xml");
const ROBOT_QOS: &str = include_str!("../../../docs/samples/robot_qos.xml");
const SENSOR_TOPICS: &str = include_str!("../../../docs/samples/sensor_topics.xml");
const SENSOR_QOS: &str = include_str!("../../../docs/samples/sensor_qos.xml");

fn read(documents: &[(&str, &str)]) -> Catalog {
    let documents: Vec<Document> = documents
        .iter()
        .map(|(name, content)| Document {
            name: (*name).into(),
            content: (*content).into(),
        })
        .collect();
    Catalog::read(&documents)
}

fn robot() -> Catalog {
    read(&[
        ("robot_topics.xml", ROBOT_TOPICS),
        ("robot_qos.xml", ROBOT_QOS),
    ])
}

/// `(code, document, line)` of every problem.
fn problems(catalog: &Catalog) -> Vec<(&str, &str, Option<u32>)> {
    let all = catalog.problems.iter();
    all.map(|p| (p.code, p.document.as_str(), p.line)).collect()
}

fn dds(body: &str) -> String {
    format!("<dds>\n{body}\n</dds>")
}

#[test]
fn two_documents_are_read_as_one() {
    let catalog = robot();
    assert_eq!(problems(&catalog), []);
    let counts: Vec<_> = catalog
        .documents
        .iter()
        .map(|d| (d.topics, d.types, d.qos_profiles))
        .collect();
    assert_eq!(counts, [(2, 5, 0), (0, 0, 4)]);
    assert_eq!(catalog.domains[0].name, "Depot::Robots");
    assert_eq!(catalog.domains[0].id, 20);

    let control = &catalog.participants[1];
    assert_eq!(
        (control.name.as_str(), control.domain_id),
        ("Apps::ControlRoom", Some(20))
    );
    assert_eq!(control.writers[0].name, "Orders::OrderWriter");
    assert_eq!(control.writers[0].qos.history, HistoryKind::KeepAll);
    assert_eq!(control.writers[0].qos.lifespan_ns, Some(30_000_000_000));

    let state = catalog.topic("RobotState", 20).unwrap();
    assert!(state.usable && !state.suggested);
    assert_eq!(state.type_name, "robot::RobotState");
    // The QoS a document gives the topic is what a session gets unless it asks for another.
    assert_eq!(state.publish.from, QosOrigin::Endpoint);
    assert_eq!(state.publish.qos.history, HistoryKind::KeepLast(3));
    assert_eq!(state.subscribe.qos.history, HistoryKind::KeepLast(10));

    // Sizes may be constants, which used to be lost.
    let battery = catalog.schema.resolve_struct("robot::Battery").unwrap();
    assert_eq!(battery.members[2].array_len, Some(4));
}

#[test]
fn a_profile_takes_over_its_base_and_the_defaults_are_those_of_dds() {
    let catalog = robot();
    let latest = catalog
        .qos_profiles
        .iter()
        .find(|p| p.name.ends_with("LatestState"));
    let latest = latest.unwrap();
    assert_eq!(latest.publish.reliability, ReliabilityKind::Reliable);
    assert_eq!(latest.publish.durability, DurabilityKind::TransientLocal);
    let set: Vec<_> = latest.publish.from_document.iter().copied().collect();
    assert_eq!(set, ["durability", "history", "reliability"]);

    let catalog = read(&[("t.idl", "struct Plain { long a; };")]);
    let topic = &catalog.topics[0];
    assert_eq!((topic.name.as_str(), topic.suggested), ("Plain", true));
    assert_eq!(topic.publish.from, QosOrigin::Dds);
    // Reliable writers, best-effort readers, one sample kept.
    assert_eq!(topic.publish.qos.reliability, ReliabilityKind::Reliable);
    assert_eq!(topic.subscribe.qos.reliability, ReliabilityKind::BestEffort);
    assert_eq!(topic.subscribe.qos.history, HistoryKind::KeepLast(1));
}

#[test]
fn every_policy_is_read() {
    let qos = dds(r#"<qos_library name="L"><qos_profile name="P">
        <publisher_qos><partition><name><element>a</element><element> b </element></name></partition></publisher_qos>
        <datawriter_qos>
          <deadline><period><sec>1</sec><nanosec>500000000</nanosec></period></deadline>
          <lifespan><duration><sec>DURATION_INFINITE_SEC</sec></duration></lifespan>
          <ownership><kind>EXCLUSIVE_OWNERSHIP_QOS</kind></ownership>
          <ownership_strength><value>7</value></ownership_strength>
          <destination_order><kind>BY_SOURCE_TIMESTAMP_DESTINATIONORDER_QOS</kind></destination_order>
          <resource_limits><max_samples>32</max_samples><max_instances>LENGTH_UNLIMITED</max_instances></resource_limits>
        </datawriter_qos>
        <datareader_qos><time_based_filter><minimum_separation><nanosec>1000</nanosec></minimum_separation></time_based_filter></datareader_qos>
      </qos_profile></qos_library>"#);
    let catalog = read(&[("q.xml", &qos)]);
    assert_eq!(problems(&catalog), []);
    let (publish, subscribe) = (
        &catalog.qos_profiles[0].publish,
        &catalog.qos_profiles[0].subscribe,
    );
    assert_eq!(publish.partitions, ["a", "b"]);
    assert_eq!(publish.deadline_ns, Some(1_500_000_000));
    assert_eq!(publish.lifespan_ns, None);
    assert_eq!(
        (publish.exclusive_ownership, publish.ownership_strength),
        (true, 7)
    );
    assert!(publish.by_source_timestamp);
    assert_eq!(
        (publish.max_samples, publish.max_instances),
        (Some(32), None)
    );
    assert_eq!(subscribe.minimum_separation_ns, 1000);
    // One side does not change the other.
    assert!(!subscribe.exclusive_ownership && subscribe.partitions.is_empty());
}

#[test]
fn problems_name_the_place() {
    let topics = r#"<dds>
  <types>
    <struct name="Half"><member name="m" type="nonBasic" nonBasicTypeName="Gone"/></struct>
    <struct name="Loop"><member name="again" type="nonBasic" nonBasicTypeName="Loop"/></struct>
    <struct name="Keyed"><member name="id" type="int32" key="true"/></struct>
    <union name="Either"/>
  </types>
  <domain_library name="D"><domain name="One" domain_id="999">
    <topic name="A" register_type_ref="Half"/>
    <topic name="B" register_type_ref="Missing"/>
    <topic name="C" register_type_ref="Keyed"/>
    <topic name="C" register_type_ref="Keyed"/>
    <topic name="D"/>
  </domain></domain_library>
  <domain_participant_library name="P"><domain_participant name="N" domain_ref="D::One">
    <publisher name="P">
      <data_writer name="W" topic_ref="Nowhere"/>
      <data_writer name="V" topic_ref="C"><datawriter_qos base_name="Q::Gone"/></data_writer>
    </publisher>
  </domain_participant></domain_participant_library>
</dds>"#;
    let qos = r#"<dds><qos_library name="Q">
  <qos_profile name="A" base_name="Q::B"/>
  <qos_profile name="B" base_name="Q::A"/>
  <qos_profile name="C"><datawriter_qos>
    <reliability><kind>SOMETIMES</kind></reliability>
    <liveliness><kind>AUTOMATIC_LIVELINESS_QOS</kind></liveliness>
    <durability><kind>PERSISTENT_DURABILITY_QOS</kind></durability>
  </datawriter_qos></qos_profile>
  <qos_profile name="D"><datareader_qos>
    <history><depth>9</depth></history>
    <resource_limits><max_samples>3</max_samples></resource_limits>
  </datareader_qos></qos_profile>
</qos_library></dds>"#;
    let catalog = read(&[("t.xml", topics), ("q.xml", qos)]);
    let found = problems(&catalog);
    for expected in [
        ("unknown_field_type", "t.xml", Some(3)),
        ("recursive_type", "t.xml", Some(4)),
        ("keys_ignored", "t.xml", Some(5)),
        ("type_note", "t.xml", Some(6)),
        ("invalid_domain_id", "t.xml", Some(8)),
        ("unknown_type", "t.xml", Some(10)),
        ("duplicate", "t.xml", Some(12)),
        ("topic_without_type", "t.xml", Some(13)),
        ("unknown_topic", "t.xml", Some(17)),
        ("unknown_reference", "t.xml", Some(18)),
        ("based_on_itself", "q.xml", Some(3)),
        ("based_on_itself", "q.xml", Some(2)),
        ("invalid_qos_value", "q.xml", Some(5)),
        ("policy_not_supported", "q.xml", Some(6)),
        ("durability_in_memory", "q.xml", Some(7)),
        ("contradicting_qos", "q.xml", Some(9)),
    ] {
        assert!(found.contains(&expected), "{expected:?} not in {found:#?}");
    }
    assert_eq!(found.len(), 16, "{found:#?}");
    // What still can be used is kept, errors come first.
    let usable: Vec<_> = catalog
        .topics
        .iter()
        .map(|t| (t.name.as_str(), t.usable))
        .collect();
    assert_eq!(usable, [("A", false), ("B", false), ("C", true)]);
    assert_eq!(catalog.problems[0].severity, Severity::Error);
}

#[test]
fn unreadable_documents_do_not_hide_the_others() {
    let catalog = read(&[
        ("broken.xml", "<dds>\n  <types>\n</dds>"),
        ("page.xml", "<html/>"),
        ("bad.idl", "struct A {\n  long a\n};"),
        ("empty.xml", " "),
        ("nothing.xml", "<dds/>"),
        ("sensor_topics.xml", SENSOR_TOPICS),
    ]);
    let found = problems(&catalog);
    assert_eq!(
        found
            .iter()
            .map(|(code, document, _)| (*code, *document))
            .collect::<Vec<_>>(),
        [
            ("invalid_idl", "bad.idl"),
            ("invalid_xml", "broken.xml"),
            ("empty_document", "empty.xml"),
            ("nothing_found", "nothing.xml"),
            ("not_a_dds_document", "page.xml"),
        ]
    );
    assert_eq!(found[1].2, Some(3));
    assert!(found[0].2.is_some());
    assert_eq!(catalog.topics.len(), 1);
}

#[test]
fn typedefs_and_base_types_are_resolved() {
    let xml = dds(r#"<types>
        <const name="N" type="long" value="2"/>
        <typedef name="Matrix" type="float32" arrayDimensions="N,3"/>
        <typedef name="Names" type="string" sequenceMaxLength="4"/>
        <struct name="Base"><member name="id" type="int32"/></struct>
        <struct name="Whole" baseType="Base">
          <member name="matrix" type="nonBasic" nonBasicTypeName="Matrix"/>
          <member name="names" type="nonBasic" nonBasicTypeName="Names"/>
        </struct></types>"#);
    let catalog = read(&[("t.xml", &xml)]);
    assert_eq!(problems(&catalog), []);
    let whole = catalog.schema.resolve_struct("Whole").unwrap();
    let members: Vec<_> = whole
        .members
        .iter()
        .map(|m| (m.name.as_str(), m.kind.as_str(), m.array_len, m.is_sequence))
        .collect();
    assert_eq!(
        members,
        [
            ("id", "int32", None, false),
            ("matrix", "float32", Some(6), false),
            ("names", "string", None, true)
        ]
    );
}

fn request(topic: &str, publish: bool, subscribe: bool, profile: Option<&str>) -> TopicRequest {
    TopicRequest {
        topic: topic.into(),
        publish,
        subscribe,
        publish_profile: profile.map(str::to_owned),
        subscribe_profile: profile.map(str::to_owned),
        ..TopicRequest::default()
    }
}

#[test]
fn a_plan_needs_only_a_topic() {
    let catalog = read(&[("s.xml", SENSOR_TOPICS), ("q.xml", SENSOR_QOS)]);
    let plan = catalog
        .plan(10, &request("RoomClimate", true, false, None))
        .unwrap();
    assert_eq!(plan.type_name, "RoomSensor");
    assert!(plan.subscribe.is_none());
    // The profile the document marks as default.
    assert_eq!(
        plan.publish.unwrap().reliability,
        ReliabilityKind::BestEffort
    );
    let plain = catalog
        .plan(10, &request("RoomClimate", true, false, Some("")))
        .unwrap();
    assert_eq!(
        plain.publish.unwrap().reliability,
        ReliabilityKind::Reliable
    );

    let mut own = request("MyTopic", true, true, None);
    assert!(catalog
        .plan(0, &own)
        .unwrap_err()
        .to_string()
        .contains("RoomClimate"));
    own.type_name = Some("RoomSensor".into());
    assert_eq!(catalog.plan(0, &own).unwrap().registered_type, "RoomSensor");
    for wrong in [
        request("RoomClimate", false, false, None),
        request("RoomClimate", true, false, Some("Nope")),
        request(" ", true, false, None),
    ] {
        assert!(catalog.plan(10, &wrong).is_err());
    }
}

fn open(catalog: &Catalog, domain: u16, requests: &[TopicRequest]) -> RtpsTransport {
    RtpsTransport::open_topics(TopicsConfig {
        schema: catalog.schema.clone(),
        domain,
        local_only: true,
        network: None,
        topics: requests
            .iter()
            .map(|r| catalog.plan(20, r).unwrap())
            .collect(),
    })
    .unwrap()
}

/// Polls all sessions in turn until `done` says so.
fn until<T>(
    sessions: &mut [&mut RtpsTransport],
    mut done: impl FnMut(usize, &Event) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        for (index, session) in sessions.iter_mut().enumerate() {
            if let Some(event) = session.poll(Duration::from_millis(5)).unwrap() {
                if let Some(result) = done(index, &event) {
                    return result;
                }
            }
        }
    }
    panic!("nothing within 10 s");
}

fn message(event: &Event) -> Option<Message> {
    match event {
        Event::Message(message) => Some(message.clone()),
        _ => None,
    }
}

/// Topics go both ways, on the loopback adapter only; nothing in the documents says which
/// program this is.
#[test]
fn prepared_sessions_exchange_samples_of_several_topics() {
    let catalog = robot();
    let mut robot = open(
        &catalog,
        120,
        &[
            request("RobotState", true, false, None),
            request("RobotOrder", false, true, None),
        ],
    );
    let state = serde_json::json!({"sequence": 1, "mode": "AUTOMATIC",
        "position": {"x_m": 1.5}, "battery": {"cell_volts": [4.0, 4.5]},
        "notices": [{"severity": "WARNING", "text": "low"}]});
    // Published before anybody listens: transient local keeps it for later.
    robot.send("", &Payload::Structured(state), None).unwrap();
    let mut control = open(
        &catalog,
        120,
        &[
            request("RobotState", false, true, None),
            request("RobotOrder", true, false, None),
        ],
    );
    // Orders are volatile, so they need the reader to be there first. Also wait for
    // control's RobotState reader to report matched=1 before testing its drop to 0 later.
    let order_ready = Status::Peers {
        topic: "RobotOrder".into(),
        side: Side::Publish,
        count: 1,
    };
    let state_ready = Status::Peers {
        topic: "RobotState".into(),
        side: Side::Subscribe,
        count: 1,
    };
    let (mut state, mut order_matched, mut state_matched) = (None, false, false);
    until(&mut [&mut robot, &mut control], |_, event| {
        state = state.take().or_else(|| message(event));
        order_matched |= *event == Event::Status(order_ready.clone());
        state_matched |= *event == Event::Status(state_ready.clone());
        (order_matched && state_matched && state.is_some()).then_some(())
    });
    let got = state.unwrap();
    let Payload::Structured(value) = &got.payload else {
        panic!("{got:?}")
    };
    assert_eq!(value["mode"], "AUTOMATIC");
    assert_eq!(
        value["battery"]["cell_volts"],
        serde_json::json!([4.0, 4.5, 0.0, 0.0])
    );
    assert_eq!(value["notices"][0]["severity"], "WARNING");
    let sample = got.sample.unwrap();
    assert_eq!(sample.topic, "RobotState");
    assert_eq!(sample.writer.unwrap().len(), 32);
    assert!(got.source_time.is_some());

    let order = Payload::Structured(serde_json::json!({"order_number": 7}));
    control.send("", &order, Some("RobotOrder")).unwrap();
    let got = until(&mut [&mut robot, &mut control], |_, event| message(event));
    assert_eq!(got.sample.unwrap().topic, "RobotOrder");

    // Wrong samples and topics are refused in words, not sent as something else.
    for (value, topic, why) in [
        (
            serde_json::json!({"order_number": -1}),
            None,
            "order_number",
        ),
        (serde_json::json!({"mode": "FLYING"}), None, "PARKED"),
        (
            serde_json::json!({"destination": {"z": 1}}),
            None,
            "destination.z",
        ),
        (
            serde_json::json!({}),
            Some("RobotState"),
            "does not publish",
        ),
    ] {
        let refused = control
            .send("", &Payload::Structured(value), topic)
            .unwrap_err();
        assert!(refused.to_string().contains(why), "{refused}");
    }

    // The other side leaving is noticed.
    robot.close().unwrap();
    until(&mut [&mut control], |_, event| {
        let left = Event::Status(Status::Peers {
            topic: "RobotState".into(),
            side: Side::Subscribe,
            count: 0,
        });
        (*event == left).then_some(())
    });
}

#[test]
fn qos_that_does_not_fit_is_reported_on_both_sides() {
    let catalog = robot();
    let publish = request("RobotState", true, false, Some("RobotQos::BestEffort"));
    let subscribe = request("RobotState", false, true, Some("RobotQos::LatestState"));
    let mut publisher = open(&catalog, 121, &[publish]);
    let mut subscriber = open(&catalog, 121, &[subscribe]);
    let mut seen = [false, false];
    until(&mut [&mut publisher, &mut subscriber], |index, event| {
        if let Event::Status(Status::QosMismatch { policies, side, .. }) = event {
            assert!(policies.contains(&"reliability".to_owned()), "{policies:?}");
            assert!(policies.contains(&"durability".to_owned()), "{policies:?}");
            assert_eq!(*side, [Side::Publish, Side::Subscribe][index]);
            seen[index] = true;
        }
        seen.iter().all(|s| *s).then_some(())
    });
}

#[test]
fn a_silence_longer_than_the_deadline_is_reported_once() {
    let qos = dds(
        r#"<qos_library name="Q"><qos_profile name="Quick" is_default_qos="true">
        <datawriter_qos><deadline><period><nanosec>200000000</nanosec></period></deadline></datawriter_qos>
        <datareader_qos><deadline><period><nanosec>200000000</nanosec></period></deadline></datareader_qos>
        </qos_profile></qos_library>"#,
    );
    let catalog = read(&[("t.idl", "struct T { long a; };"), ("q.xml", &qos)]);
    let mut both = open(&catalog, 122, &[request("T", true, true, None)]);
    until(&mut [&mut both], |_, event| {
        matches!(
            event,
            Event::Status(Status::Peers {
                side: Side::Publish,
                count: 1,
                ..
            })
        )
        .then_some(())
    });
    let sample = Payload::Structured(serde_json::json!({"a": 1}));
    both.send("", &sample, None).unwrap();
    let mut missed = Vec::new();
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        if let Some(Event::Status(Status::DeadlineMissed { side, count, .. })) =
            both.poll(Duration::from_millis(20)).unwrap()
        {
            missed.push((side, count));
        }
    }
    missed.sort_by_key(|(side, _)| *side == Side::Subscribe);
    assert_eq!(missed, [(Side::Publish, 1), (Side::Subscribe, 1)]);
}
