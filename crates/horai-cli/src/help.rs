//! Examples shown below the options by `--help`. The tests run them as they are, with `$ID`
//! replaced by a session.

pub const CREATE: &str = r#"Examples:
  horai session create --transport tcp --target 127.0.0.1:9000 --framing crlf
  horai session create --transport tcp --role server --bind 127.0.0.1:0
  horai session create --transport udp --bind 127.0.0.1:0 --target 127.0.0.1:9001
  horai session create --transport udp --bind 0.0.0.0:0 --target 239.1.2.3:5000 --multicast 239.1.2.3
  horai session create --transport udp --bind 127.0.0.1:0 --target 127.255.255.255:9001 --broadcast
  horai session create --transport dds --document robot_topics.xml --document robot_qos.xml --topic RobotState=subscribe --local-only
  horai session create --transport dds --xml-file app.xml --participant Lib::Node --writer Pub::W --reader "" --qos Lib::Reliable

dds: either --document with --topic, or a file with --participant, --writer and --reader. --writer
and --reader may be empty, but both are needed there."#;

pub const SEND: &str = r#"Examples:
  horai send $ID --text PING
  horai send $ID --text PING --repeat 10 --interval-ms 20
  horai send $ID --hex "02 48 69 03" --checksum crc16m
  horai send $ID --json '{"id":7,"name":"signal","active":true}'
  horai send $ID --blocks '[{"kind":"ctrl","ctrl":"STX"},{"kind":"int","intType":"u16be","val":"258","label":"Length"},{"kind":"str","val":"abc"},{"kind":"hex","val":"ff 00"},{"kind":"ctrl","ctrl":"ETX"}]'

Blocks: ctrl (STX, ETX, ...), hex, int (u8, u16be, u16le, u32be, u32le) and str, sent in order.
A label is optional and names the field in 'horai dissect'.
Windows PowerShell 5.1 drops the inner quotes of JSON; write them as \" there or use PowerShell 7."#;

pub const BUILD: &str = r#"Examples:
  horai packet build --text 123456789 --checksum crc16m
  horai packet build --hex "01 03 00 00 00 0a" --checksum crc16m
  horai packet build --blocks '[{"kind":"ctrl","ctrl":"STX"},{"kind":"int","intType":"u16be","val":"258","label":"Length"},{"kind":"str","val":"abc"},{"kind":"hex","val":"ff 00"},{"kind":"ctrl","ctrl":"ETX"}]'

Blocks: ctrl (STX, ETX, ...), hex, int (u8, u16be, u16le, u32be, u32le) and str, in order.
Windows PowerShell 5.1 drops the inner quotes of JSON; write them as \" there or use PowerShell 7."#;

pub const SCENARIO: &str = r#"Example of a scenario file, echo.json:
  {
    "name": "echo",
    "steps": [
      {"kind": "send", "mode": "text", "payload": "PING"},
      {"kind": "expect", "match": "text", "pattern": "PING", "timeout": 1500},
      {"kind": "delay", "ms": 100},
      {"kind": "send", "mode": "hex", "payload": "02 01", "checksum": "crc16m"},
      {"kind": "expect", "match": "hex", "pattern": "02 01"},
      {"kind": "loop", "count": 2}
    ]
  }

  horai scenario save echo.json
  horai scenario run $ID echo.json
  horai scenario run $ID echo

send: mode is text, json or hex; "to" and "checksum" are optional.
expect: waits "timeout" milliseconds for a message since the last send; an empty pattern takes any.
loop: runs everything above it "count" times in total."#;

pub const WATCH: &str = r#"Examples:
  horai watch $ID
  horai watch $ID --filter 'rx && payload contains "PONG"' --json

--json prints one object per line with "event": frame, status, missed or closed."#;
