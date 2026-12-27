//! Safe wrapper over the C shim (`shim/sf_dds_shim.c`). Only compiled with `feature = "connext"`.

use std::ffi::{c_char, c_int, c_uint, CStr, CString};
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant, SystemTime};

use sf_core::{
    Capabilities, Error, Event, Message, Payload, Result, SourceTime, TimeDomain, Transport,
};

use crate::{capabilities, DdsConfig};

#[repr(C)]
struct SfDds {
    _opaque: [u8; 0],
}

extern "C" {
    fn sf_dds_open(
        xml_url: *const c_char,
        config: *const c_char,
        err: *mut c_char,
        cap: usize,
    ) -> *mut SfDds;
    fn sf_dds_close(h: *mut SfDds);
    fn sf_dds_write_json(
        h: *mut SfDds,
        writer: *const c_char,
        json: *const c_char,
        err: *mut c_char,
        cap: usize,
    ) -> c_int;
    fn sf_dds_take_json(
        h: *mut SfDds,
        reader: *const c_char,
        json_out: *mut *mut c_char,
        sec: *mut c_int,
        nsec: *mut c_uint,
        err: *mut c_char,
        cap: usize,
    ) -> c_int;
    fn sf_dds_writer_matched(h: *mut SfDds, writer: *const c_char) -> c_int;
    fn sf_dds_reader_matched(h: *mut SfDds, reader: *const c_char) -> c_int;
    fn sf_dds_free_string(s: *mut c_char);
}

const ERR_CAP: usize = 512;

fn err_string(buf: &[u8]) -> String {
    CStr::from_bytes_until_nul(buf)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn cstr(s: &str, what: &str) -> Result<CString> {
    CString::new(s).map_err(|_| Error::Config(format!("{what} contains a NUL byte")))
}

/// `file:///C:/dir/app.xml` for an existing file, without Windows verbatim prefixes.
fn file_url(path: &Path) -> Result<String> {
    let abs = path
        .canonicalize()
        .map_err(|e| Error::Config(format!("cannot open XML '{}': {e}", path.display())))?;
    let s = abs.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s);
    let url = if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    };
    Ok(url.replace(' ', "%20"))
}

pub struct DdsTransport {
    caps: Capabilities,
    cfg: DdsConfig,
    handle: *mut SfDds,
    next_reader: usize,
}

// SAFETY: the Connext C API is thread-safe for the entity calls used here, and this type owns the
// only handle (it is closed exactly once in `close`/`Drop`).
unsafe impl Send for DdsTransport {}

impl DdsTransport {
    pub fn open(cfg: DdsConfig) -> Result<Self> {
        let url = cstr(
            &file_url(&crate::resolve_xml_path(&cfg.xml_path)?)?,
            "xml path",
        )?;
        let name = cstr(&cfg.participant, "participant name")?;
        let mut err = [0u8; ERR_CAP];
        // SAFETY: pointers are valid NUL-terminated strings / a writable buffer of ERR_CAP bytes.
        let handle = unsafe {
            sf_dds_open(
                url.as_ptr(),
                name.as_ptr(),
                err.as_mut_ptr().cast(),
                ERR_CAP,
            )
        };
        if handle.is_null() {
            return Err(Error::Backend(err_string(&err)));
        }
        Ok(Self {
            caps: capabilities(),
            cfg,
            handle,
            next_reader: 0,
        })
    }

    /// Remote readers matched with `writer` (use to wait for discovery).
    pub fn writer_matched(&self, writer: &str) -> Result<u32> {
        let w = cstr(writer, "writer name")?;
        // SAFETY: handle is live while self exists; `w` is a valid C string.
        let n = unsafe { sf_dds_writer_matched(self.handle, w.as_ptr()) };
        u32::try_from(n).map_err(|_| Error::UnknownEndpoint(writer.to_string()))
    }

    /// Remote writers matched with `reader`.
    pub fn reader_matched(&self, reader: &str) -> Result<u32> {
        let r = cstr(reader, "reader name")?;
        // SAFETY: as above.
        let n = unsafe { sf_dds_reader_matched(self.handle, r.as_ptr()) };
        u32::try_from(n).map_err(|_| Error::UnknownEndpoint(reader.to_string()))
    }

    fn take_one(&self, reader: &str) -> Result<Option<Message>> {
        let r = cstr(reader, "reader name")?;
        let mut json: *mut c_char = ptr::null_mut();
        let (mut sec, mut nsec) = (0 as c_int, 0 as c_uint);
        let mut err = [0u8; ERR_CAP];
        // SAFETY: out-pointers are valid for writes; `json` is freed below when set.
        let rc = unsafe {
            sf_dds_take_json(
                self.handle,
                r.as_ptr(),
                &mut json,
                &mut sec,
                &mut nsec,
                err.as_mut_ptr().cast(),
                ERR_CAP,
            )
        };
        match rc {
            0 => Ok(None),
            1 => {
                // SAFETY: rc == 1 means `json` is a NUL-terminated heap string we now own.
                let text = unsafe { CStr::from_ptr(json) }
                    .to_string_lossy()
                    .into_owned();
                // SAFETY: allocated by the shim; freed exactly once.
                unsafe { sf_dds_free_string(json) };
                let value = serde_json::from_str(&text)
                    .map_err(|e| Error::Codec(format!("DDS sample is not valid JSON: {e}")))?;
                Ok(Some(Message {
                    endpoint: reader.to_string(),
                    payload: Payload::Structured(value),
                    peer: None,
                    received_at: SystemTime::now(),
                    source_time: Some(SourceTime {
                        domain: TimeDomain::SourceWallClock,
                        nanos: i64::from(sec) * 1_000_000_000 + i64::from(nsec),
                    }),
                    sample: None,
                }))
            }
            _ => Err(Error::Backend(err_string(&err))),
        }
    }
}

impl Transport for DdsTransport {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn send(&mut self, endpoint: &str, payload: &Payload, to: Option<&str>) -> Result<()> {
        if self.handle.is_null() {
            return Err(Error::Closed);
        }
        if to.is_some() {
            return Err(Error::Unsupported {
                kind: sf_core::TransportKind::Dds,
                feature: "addressing a single peer (DDS routes by topic)",
            });
        }
        if !self.cfg.writers.iter().any(|w| w == endpoint) {
            return Err(Error::UnknownEndpoint(endpoint.to_string()));
        }
        let Payload::Structured(value) = payload else {
            return Err(Error::Codec("DDS needs a structured (JSON) payload".into()));
        };
        let json = cstr(&value.to_string(), "payload")?;
        let w = cstr(endpoint, "writer name")?;
        let mut err = [0u8; ERR_CAP];
        // SAFETY: valid handle and C strings; error buffer is ERR_CAP bytes.
        let rc = unsafe {
            sf_dds_write_json(
                self.handle,
                w.as_ptr(),
                json.as_ptr(),
                err.as_mut_ptr().cast(),
                ERR_CAP,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(Error::Backend(err_string(&err)))
        }
    }

    /// Polls readers round-robin (2 ms cadence). A WaitSet/listener is the planned replacement.
    fn poll(&mut self, timeout: Duration) -> Result<Option<Event>> {
        if self.handle.is_null() {
            return Err(Error::Closed);
        }
        let deadline = Instant::now() + timeout;
        loop {
            for _ in 0..self.cfg.readers.len() {
                let idx = self.next_reader % self.cfg.readers.len();
                self.next_reader = self.next_reader.wrapping_add(1);
                if let Some(m) = self.take_one(&self.cfg.readers[idx].clone())? {
                    return Ok(Some(Event::Message(m)));
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn close(&mut self) -> Result<()> {
        if !self.handle.is_null() {
            // SAFETY: handle is live and closed exactly once (nulled right after).
            unsafe { sf_dds_close(self.handle) };
            self.handle = ptr::null_mut();
        }
        Ok(())
    }
}

impl Drop for DdsTransport {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<dds>
  <types>
    <struct name="Telemetry">
      <member name="id" type="int32" key="true"/>
      <member name="name" type="string" stringMaxLength="32"/>
      <member name="value" type="float64"/>
      <member name="active" type="boolean"/>
    </struct>
  </types>
  <qos_library name="Q">
    <qos_profile name="Loopback">
      <domain_participant_qos>
        <transport_builtin><mask>UDPv4</mask></transport_builtin>
        <discovery><initial_peers><element>127.0.0.1</element></initial_peers></discovery>
        <property><value><element>
          <name>dds.transport.UDPv4.builtin.parent.allow_interfaces_list</name>
          <value>127.0.0.1</value>
        </element></value></property>
      </domain_participant_qos>
      <datawriter_qos><reliability><kind>RELIABLE_RELIABILITY_QOS</kind></reliability></datawriter_qos>
      <datareader_qos><reliability><kind>RELIABLE_RELIABILITY_QOS</kind></reliability></datareader_qos>
    </qos_profile>
  </qos_library>
  <domain_library name="D">
    <domain name="Dom" domain_id="87">
      <register_type name="TelemetryType" type_ref="Telemetry"/>
      <topic name="Telemetry" register_type_ref="TelemetryType"/>
    </domain>
  </domain_library>
  <domain_participant_library name="App">
    <domain_participant name="Pub" domain_ref="D::Dom">
      <domain_participant_qos base_name="Q::Loopback"/>
      <publisher name="P"><data_writer name="W" topic_ref="Telemetry"><datawriter_qos base_name="Q::Loopback"/></data_writer></publisher>
    </domain_participant>
    <domain_participant name="Sub" domain_ref="D::Dom">
      <domain_participant_qos base_name="Q::Loopback"/>
      <subscriber name="S"><data_reader name="R" topic_ref="Telemetry"><datareader_qos base_name="Q::Loopback"/></data_reader></subscriber>
    </domain_participant>
  </domain_participant_library>
</dds>"#;

    /// Needs a local RTI install + license: `NDDSHOME=... cargo test -p sf-dds --features connext`
    /// with the RTI `lib/<arch>` directory on PATH/LD_LIBRARY_PATH.
    #[test]
    fn xml_only_pub_sub_roundtrip() {
        let dir = std::env::temp_dir().join(format!("sf-dds-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xml = dir.join("app.xml");
        std::fs::write(&xml, XML).unwrap();

        let mut publisher = DdsTransport::open(DdsConfig {
            xml_path: xml.clone(),
            participant: "App::Pub".into(),
            writers: vec!["P::W".into()],
            readers: vec![],
        })
        .expect("open publisher");
        let mut subscriber = DdsTransport::open(DdsConfig {
            xml_path: xml,
            participant: "App::Sub".into(),
            writers: vec![],
            readers: vec!["S::R".into()],
        })
        .expect("open subscriber");

        // Wait for discovery/matching instead of sleeping a fixed time.
        let start = Instant::now();
        while publisher.writer_matched("P::W").unwrap() == 0 {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "writer never matched a reader"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(subscriber.reader_matched("S::R").unwrap(), 1);

        let sample = json!({"id": 7, "name": "alpha", "value": 12.5, "active": true});
        publisher
            .send("P::W", &Payload::Structured(sample.clone()), None)
            .unwrap();

        let mut got = None;
        for _ in 0..100 {
            if let Some(Event::Message(m)) = subscriber.poll(Duration::from_millis(100)).unwrap() {
                got = Some(m);
                break;
            }
        }
        let m = got.expect("sample not received");
        assert_eq!(m.endpoint, "S::R");
        assert_eq!(m.payload, Payload::Structured(sample));
        assert_eq!(m.source_time.unwrap().domain, TimeDomain::SourceWallClock);

        // Errors surface instead of crashing.
        assert!(matches!(
            publisher.send("P::Nope", &Payload::Structured(json!({})), None),
            Err(Error::UnknownEndpoint(_))
        ));
        assert!(publisher
            .send(
                "P::W",
                &Payload::Structured(json!({"id": "not a number"})),
                None
            )
            .is_err());
        assert!(DdsTransport::open(DdsConfig {
            xml_path: dir.join("missing.xml"),
            participant: "App::Pub".into(),
            writers: vec![],
            readers: vec![],
        })
        .is_err());

        publisher.close().unwrap();
        subscriber.close().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }
}
