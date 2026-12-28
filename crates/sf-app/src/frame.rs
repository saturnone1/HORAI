//! A message as filters and the dissector see it, independent of who asked.

use crate::{
    manager::{Record, RecordBody},
    packet::Span,
    topics::{self, TopicChoice},
    Data, Profile, SampleMeta, TcpFraming,
};
use serde::Serialize;
use sf_core::TransportKind;
use std::net::SocketAddr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Tx,
    Rx,
    /// A command that was refused; nothing went out.
    Err,
}

#[derive(Debug, Clone, Serialize)]
pub struct Frame {
    pub seq: u64,
    pub millis: u64,
    pub transport: TransportKind,
    pub dir: Direction,
    /// Unknown for DDS, which routes by topic.
    pub src: Option<SocketAddr>,
    pub dst: Option<SocketAddr>,
    /// The other side: an address, `*` for all clients of a TCP server, or the topic or writer
    /// for DDS.
    pub peer: String,
    /// Local address the session is bound to.
    pub adapter: Option<SocketAddr>,
    pub framing: Option<TcpFraming>,
    /// Why the command was refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<Span>,
    /// Only for samples received by a DDS session by topic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dds: Option<SampleMeta>,
    #[serde(flatten)]
    pub data: Data,
}

impl Frame {
    /// `None` for records that are not messages (status, closed).
    pub fn from_record(
        profile: &Profile,
        local: Option<SocketAddr>,
        record: &Record,
    ) -> Option<Self> {
        let (transport, target, peer, framing) = match profile {
            Profile::Tcp {
                target, framing, ..
            } => (
                TransportKind::Tcp,
                target.as_deref().and_then(|s| s.parse::<SocketAddr>().ok()),
                // A server without a destination sends to every client.
                target.clone().unwrap_or_else(|| "*".to_owned()),
                Some(*framing),
            ),
            Profile::Udp { target, .. } => (
                TransportKind::Udp,
                target.parse::<SocketAddr>().ok(),
                target.clone(),
                None,
            ),
            Profile::Dds { writer, .. } => (TransportKind::Dds, None, writer.clone(), None),
            Profile::DdsTopics(profile) => {
                // Without a destination there is only one topic to publish.
                let published = |c: &&TopicChoice| c.direction != topics::Direction::Subscribe;
                let topic = profile.topics.iter().find(published);
                let topic = topic.map_or_else(String::new, |c| c.topic.clone());
                (TransportKind::Dds, None, topic, None)
            }
        };
        let mut frame = Self {
            seq: record.seq,
            millis: record.millis,
            transport,
            dir: Direction::Tx,
            src: local,
            dst: target,
            peer,
            adapter: local,
            framing,
            reason: None,
            spans: vec![],
            dds: None,
            data: vec![].into(),
        };
        match &record.body {
            RecordBody::Tx {
                to, data, spans, ..
            } => {
                if let Some(to) = to {
                    frame.dst = to.parse().ok();
                    frame.peer.clone_from(to);
                }
                frame.data = data.clone();
                frame.spans.clone_from(spans);
            }
            RecordBody::Rx {
                source, dds, data, ..
            } => {
                frame.dds.clone_from(dds);
                frame.dir = Direction::Rx;
                frame.src = source.parse().ok();
                frame.dst = local;
                frame.peer.clone_from(source);
                frame.data = data.clone();
            }
            RecordBody::Rejected { reason, .. } => {
                frame.dir = Direction::Err;
                frame.reason = Some(reason.clone());
            }
            RecordBody::Status { .. } | RecordBody::Closed { .. } => return None,
        }
        Some(frame)
    }
}
