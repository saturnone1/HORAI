//! `horai`: starts the HORAI server, and controls a running one from the command line or as an
//! MCP server for AI agents.

mod client;
mod help;
mod mcp;
mod tools;

use clap::{
    Arg, ArgAction, ArgMatches, Args, Command, CommandFactory, FromArgMatches, Parser, Subcommand,
};
use client::{Client, Error, Result};
use serde_json::{json, Map, Value};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

const DEFAULT_URL: &str = "http://127.0.0.1:3210";

/// TCP, UDP and DDS message workbench: server, command line and MCP server
///
/// Exit codes: 0 success, 1 failure (also of a scenario), 2 wrong usage, 3 server not reachable,
/// 4 not allowed (token), 5 not found, 6 timeout, 7 not possible in the current state.
#[derive(Parser)]
#[command(name = "horai", version)]
struct Cli {
    /// Server to talk to
    #[arg(
        long,
        global = true,
        env = "HORAI_URL",
        default_value = DEFAULT_URL
    )]
    url: String,
    /// API token; by default the one a local server saved
    #[arg(long, global = true, env = "HORAI_API_TOKEN", hide_env_values = true)]
    token: Option<String>,
    /// How to print: text for people, one JSON document, or one JSON document per line and item
    #[arg(long, global = true, value_enum, value_name = "FORMAT")]
    output_format: Option<OutputFormat>,
    /// Give up when the server does not begin to answer in this time [default: 60000]
    #[arg(long, global = true, env = "HORAI_HTTP_TIMEOUT_MS", value_name = "MS", value_parser = clap::value_parser!(u64).range(1..))]
    http_timeout_ms: Option<u64>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum)]
enum OutputFormat {
    Text,
    Json,
    Ndjson,
}

/// What went wrong, for scripts. 1 and 2 are what they always were.
fn exit_code(error: &Value) -> u8 {
    match error["code"].as_str().unwrap_or_default() {
        "invalid_arguments" => 2,
        "unreachable" => 3,
        "unauthorized" | "forbidden_host" | "forbidden_origin" => 4,
        "not_found" => 5,
        "timeout" | "send_timeout" => TIMED_OUT,
        "session_closed" | "session_limit" | "run_limit" | "already_recording"
        | "not_recording" | "no_topics" | "duplicate_req_id" | "busy" | "rejected" => 7,
        _ => 1,
    }
}

const TIMED_OUT: u8 = 6;

#[derive(Subcommand)]
enum Cmd {
    /// Start the server: browser UI and /api/v1
    Serve {
        /// Address to listen on [default: HORAI_ADDR or 127.0.0.1:3210]; one that others can
        /// reach needs --allow-remote
        #[arg(long)]
        addr: Option<String>,
        /// Let other computers in. All of them need the token, also the browser UI
        #[arg(long)]
        allow_remote: bool,
        /// Name and port by which others reach the server, such as horai.example:3210; several
        /// times for several [default with --allow-remote: any]
        #[arg(long = "allowed-host", value_name = "HOST:PORT", value_delimiter = ',')]
        allowed_hosts: Vec<String>,
        /// Where the token, scenarios and environment are kept [default: HORAI_DATA_DIR]
        #[arg(long, value_name = "DIR")]
        data_dir: Option<PathBuf>,
        /// Do not ask programs of this computer for the token; refused when others can get in
        #[arg(long, conflicts_with = "allow_remote")]
        no_auth: bool,
    },
    /// Serve the Model Context Protocol on stdin and stdout
    Mcp,
    /// Show version, DDS backend, capabilities and active sessions of the server
    Status,
    /// Check server liveness and its compact environment summary
    Health,
    /// Show inbound TCP/UDP firewall status
    Firewall,
    /// List network interfaces
    Interfaces,
    /// Show or update the connection mode and environment network profile
    #[command(subcommand)]
    Env(EnvCmd),
    /// Run the built-in samples for TCP, UDP and DDS
    #[command(subcommand)]
    Sample(SampleCmd),
    /// Open, list, show and close sessions
    #[command(subcommand)]
    Session(SessionCmd),
    /// Send a message and wait for the confirmation
    #[command(after_help = help::SEND)]
    Send {
        session_id: String,
        #[command(flatten)]
        payload: Payload,
        /// udp: send to this ip:port instead of the target; tcp server: only to this client
        #[arg(long)]
        to: Option<String>,
        /// Your id for the message
        #[arg(long)]
        req_id: Option<String>,
        /// Send this many times; the first failure ends it
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..=tools::MAX_REPEAT))]
        repeat: Option<u64>,
        /// Time from one send to the next
        #[arg(long, value_name = "MS", requires = "repeat", value_parser = clap::value_parser!(u64).range(..=tools::MAX_INTERVAL_MS))]
        interval_ms: Option<u64>,
    },
    /// Show messages of a session
    Frames {
        session_id: String,
        /// Only what follows this sequence number
        #[arg(long)]
        after: Option<u64>,
        /// Display filter, such as 'rx && payload contains "OK"'
        #[arg(long)]
        filter: Option<String>,
        #[arg(long)]
        limit: Option<u64>,
        /// Wait this long for the first message
        #[arg(long)]
        wait_ms: Option<u64>,
        /// Everything up to now instead of one page
        #[arg(long, conflicts_with = "limit")]
        all: bool,
    },
    /// Print messages as they come until the session ends or Ctrl+C
    #[command(after_help = help::WATCH)]
    Watch {
        session_id: String,
        /// Only what follows this sequence number; by default everything still in the log
        #[arg(long, default_value_t = 0)]
        after: u64,
        /// Display filter, such as 'rx && payload contains "OK"'
        #[arg(long, default_value = "", hide_default_value = true)]
        filter: String,
        /// Stop after this many messages
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
        count: Option<u64>,
        /// Stop after this time; with --count, exit code 6 when there were fewer messages
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,
        /// Go on where it stopped when the connection to the server breaks
        #[arg(long)]
        reconnect: bool,
    },
    /// Split a message into fields
    Dissect { session_id: String, seq: u64 },
    /// Check a display filter
    Filter { filter: String },
    /// Build packets and compute checksums without sending
    #[command(subcommand)]
    Packet(PacketCmd),
    /// Inspect DDS schemas (.xml, .idl, .msg)
    #[command(subcommand)]
    Dds(DdsCmd),
    /// Save, run and delete scenarios
    #[command(subcommand)]
    Scenario(ScenarioCmd),
    /// Turn the traffic of a session into a scenario
    #[command(subcommand)]
    Record(RecordCmd),
    /// Show message and byte counts
    Stats { session_id: String },
    /// Write the log of a session as CSV or JSON
    Export {
        session_id: String,
        #[arg(long, value_parser = ["csv", "json"])]
        format: String,
        #[arg(long)]
        after: Option<u64>,
        #[arg(long)]
        filter: Option<String>,
        /// File to write instead of standard output
        #[arg(long, short)]
        output: Option<PathBuf>,
        /// csv: start with a byte order mark, which Excel needs to read UTF-8
        #[arg(long)]
        bom: bool,
    },
}

#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum EnvCmd {
    /// Show the active connection mode, environment profile, and locked override fields
    Get,
    /// Update the connection mode and environment network profile
    Set {
        /// Start from a built-in preset ID (e.g. docker-bridge, kubernetes-headless)
        #[arg(long)]
        preset: Option<String>,
        /// Connection mode
        #[arg(long, value_parser = ["local", "lan", "docker", "kubernetes", "custom"])]
        mode: Option<String>,
        /// Target runtime environment
        #[arg(long = "env", value_parser = ["linux", "windows", "macos", "docker", "kubernetes"])]
        environment: Option<String>,
        /// Default transport
        #[arg(long, value_parser = ["tcp", "udp", "dds"])]
        transport: Option<String>,
        #[arg(long)]
        bind_host: Option<String>,
        #[arg(long)]
        bind_port: Option<u16>,
        #[arg(long)]
        target_host: Option<String>,
        #[arg(long)]
        target_port: Option<u16>,
        #[arg(long)]
        interface: Option<String>,
        #[arg(long = "advertised")]
        advertised_address: Option<String>,
        #[arg(long)]
        multicast: Option<bool>,
        #[arg(long)]
        multicast_group: Option<String>,
        #[arg(long, value_delimiter = ',')]
        unicast_peers: Option<Vec<String>>,
        #[arg(long)]
        dds_domain: Option<u16>,
        #[arg(long, value_parser = ["auto", "local_only", "multicast", "unicast"])]
        dds_discovery: Option<String>,
        #[arg(long)]
        dds_data_port: Option<u16>,
        #[arg(long, value_parser = ["bridge", "host", "ovs", "macvlan"])]
        docker_network: Option<String>,
        #[arg(long)]
        k8s_namespace: Option<String>,
        #[arg(long)]
        k8s_service_dns: Option<String>,
        #[arg(long)]
        k8s_pod_ip: Option<String>,
        /// Kubernetes Multus NetworkAttachmentDefinition name (e.g. horai-ovs-data)
        #[arg(long)]
        k8s_multus_network: Option<String>,
        /// Path/overlay MTU in bytes (576..=9000, e.g. 1450 for VXLAN/Geneve/OVS)
        #[arg(long)]
        mtu: Option<u16>,
        /// Explicitly reset optional network fields; may be repeated or comma-separated
        #[arg(long, value_delimiter = ',')]
        clear: Vec<String>,
    },
    /// Reset to automatic defaults or to a named preset
    Reset {
        #[arg(long)]
        preset: Option<String>,
    },
}

#[derive(Args)]
struct Payload {
    #[command(flatten)]
    content: Content,
    /// Append a checksum
    #[arg(long, value_parser = ["sum8", "sum16", "xor", "crc16m", "crc16c"])]
    checksum: Option<String>,
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct Content {
    /// UTF-8 text
    #[arg(long, allow_hyphen_values = true)]
    text: Option<String>,
    /// Hex bytes, such as "02 48 69 03"
    #[arg(long)]
    hex: Option<String>,
    /// JSON document
    #[arg(long = "json", id = "json_payload", value_name = "JSON")]
    json: Option<String>,
    /// JSON array of packet blocks
    #[arg(long, value_name = "JSON")]
    blocks: Option<String>,
}

impl Content {
    fn args(self) -> Result<Value> {
        let blocks = self.blocks.map(|text| {
            serde_json::from_str::<Value>(&text)
                .map_err(|e| Error::argument("blocks", format!("--blocks: {e}")))
        });
        let blocks = blocks.transpose()?;
        Ok(json!({"text": self.text, "hex": self.hex, "json": self.json, "blocks": blocks}))
    }
}

/// The content without the option --json, which means the output format everywhere but in `send`.
#[derive(Args)]
#[group(required = true, multiple = false)]
struct PlainContent {
    /// UTF-8 text
    #[arg(long, allow_hyphen_values = true)]
    text: Option<String>,
    /// Hex bytes, such as "02 48 69 03"
    #[arg(long)]
    hex: Option<String>,
    /// JSON array of packet blocks
    #[arg(long, value_name = "JSON")]
    blocks: Option<String>,
}

impl From<PlainContent> for Content {
    fn from(plain: PlainContent) -> Self {
        Self {
            text: plain.text,
            hex: plain.hex,
            json: None,
            blocks: plain.blocks,
        }
    }
}

// There is one value per process.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum SessionCmd {
    /// Open a session and print its id
    #[command(after_help = help::CREATE)]
    Create {
        #[arg(long, value_parser = ["tcp", "udp", "dds"])]
        transport: String,
        /// tcp: connect to the target, or accept clients on the bind address [default: client]
        #[arg(long, value_parser = ["client", "server"])]
        role: Option<String>,
        /// tcp client, udp: remote ip:port
        #[arg(long)]
        target: Option<String>,
        /// Local ip:port; required for udp and a tcp server, where port 0 picks a free one
        #[arg(long)]
        bind: Option<String>,
        /// udp: IPv4 group to join; several separated by commas
        #[arg(long, value_name = "GROUP", value_delimiter = ',')]
        multicast: Option<Vec<String>>,
        /// udp: adapter for multicast, dds: adapter to use; its name or IPv4 address
        #[arg(long, value_name = "NAME|IP")]
        interface: Option<String>,
        /// udp: allow broadcast targets; several sessions can share the port to receive them
        #[arg(long)]
        broadcast: bool,
        /// tcp: how messages are separated [default: lf]
        #[arg(long, value_parser = ["lf", "crlf", "raw", "len2be", "len4be"])]
        framing: Option<String>,
        /// dds: QoS or topic document (DDS XML, IDL or .msg), a local file or the name of one on
        /// the server; several times for several documents
        #[arg(long = "document", value_name = "FILE", requires = "topics", conflicts_with_all = ["xml", "xml_file"])]
        documents: Vec<PathBuf>,
        /// dds: topic to use, as NAME, NAME=publish, NAME=subscribe or NAME=both, then optionally
        /// ,type=TYPE ,qos=PROFILE ,pub-qos=PROFILE ,sub-qos=PROFILE; several times for several topics
        #[arg(long = "topic", value_name = "TOPIC", requires = "documents")]
        topics: Vec<String>,
        /// dds with --topic: domain ID [default: the one of the topic]
        #[arg(long, requires = "topics")]
        domain: Option<u16>,
        /// dds with --topic: use the loopback adapter only
        #[arg(long, requires = "topics")]
        local_only: bool,
        /// dds: address or host name told to peers [default: from the environment, like the next ones]
        #[arg(long)]
        advertised_address: Option<String>,
        /// dds: discovery by multicast
        #[arg(long, value_name = "true|false")]
        multicast_enabled: Option<bool>,
        /// dds: multicast group of the discovery
        #[arg(long)]
        multicast_group: Option<String>,
        /// dds: host:port of peers to look for; several separated by commas
        #[arg(long, value_delimiter = ',')]
        unicast_peers: Option<Vec<String>>,
        /// dds: UDP port of the discovery; 0 picks a free one
        #[arg(long)]
        discovery_port: Option<u16>,
        /// dds: UDP port for data; 0 picks a free one
        #[arg(long)]
        data_port: Option<u16>,
        /// dds: path MTU
        #[arg(long, value_parser = clap::value_parser!(u16).range(576..=9000))]
        mtu: Option<u16>,
        /// dds: name of an .xml, .idl or .msg file on the server
        #[arg(long)]
        xml: Option<String>,
        /// dds: local XML or IDL file, whose content is sent to the server
        #[arg(long, value_name = "FILE", conflicts_with = "xml")]
        xml_file: Option<PathBuf>,
        /// dds: QoS profile of the XML, as Library::Profile, for the writer and the reader
        #[arg(long)]
        qos: Option<String>,
        #[arg(long)]
        participant: Option<String>,
        #[arg(long)]
        writer: Option<String>,
        #[arg(long)]
        reader: Option<String>,
    },
    List,
    Get {
        session_id: String,
    },
    /// Show topics, types and QoS of a DDS topic session
    Topics {
        session_id: String,
    },
    Close {
        session_id: String,
        /// Keep the log readable
        #[arg(long)]
        keep_log: bool,
    },
}

#[derive(Subcommand)]
enum PacketCmd {
    /// Show the bytes of a packet
    #[command(after_help = help::BUILD)]
    Build {
        #[command(flatten)]
        content: PlainContent,
        /// Append a checksum
        #[arg(long, value_parser = ["sum8", "sum16", "xor", "crc16m", "crc16c"])]
        checksum: Option<String>,
    },
    /// Show the checksums of a payload
    Checksum {
        #[command(flatten)]
        content: PlainContent,
        /// Only this one
        #[arg(long, value_parser = ["sum8", "sum16", "xor", "crc16m", "crc16c"])]
        algorithm: Option<String>,
    },
}

#[derive(Subcommand)]
enum SampleCmd {
    /// List the samples and which run
    List,
    /// Open both ends of a sample on this computer, start its traffic and print the sessions
    Start {
        id: String,
        /// Start only the other side
        #[arg(long)]
        partner_only: bool,
    },
    /// Stop a sample and close its sessions
    Stop { id: String },
}

#[derive(Subcommand)]
enum DdsCmd {
    /// Show the topics and QoS profiles of documents, and problems in them
    Documents {
        /// Local files, or names of files on the server
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Describe a local schema file, or one on the server when there is no such local file
    Schema {
        xml: String,
        /// Library::Participant whose writer it is and whose domain counts
        #[arg(long)]
        participant: Option<String>,
        /// Publisher::Writer whose type to describe
        #[arg(long)]
        writer: Option<String>,
    },
}

#[derive(Subcommand)]
enum ScenarioCmd {
    List,
    Get {
        name: String,
    },
    /// Save a scenario file on the server
    #[command(after_help = help::SCENARIO)]
    Save {
        file: PathBuf,
        /// Name to use instead of the one in the file
        #[arg(long)]
        name: Option<String>,
    },
    Delete {
        name: String,
    },
    /// Run a scenario file or a saved scenario and wait for the result; exit code 1 unless it passes
    #[command(after_help = help::SCENARIO)]
    Run {
        session_id: String,
        /// File, or name of a saved scenario
        scenario: String,
        /// Stop waiting after this time, with exit code 6; the run goes on [default: no limit]
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,
        /// Return at once with the run id, for run-get and run-control
        #[arg(long, conflicts_with = "timeout_ms")]
        no_wait: bool,
    },
    /// List running and past runs, newest first
    Runs {
        /// Only runs on this session
        #[arg(long, value_name = "SESSION_ID")]
        session: Option<String>,
    },
    /// Show one run; exit code 1 when it failed or was stopped
    RunGet {
        run_id: String,
        /// Wait this long for its end
        #[arg(long, default_value_t = 0)]
        wait_ms: u64,
    },
    /// Stop, pause or resume a run
    RunControl {
        run_id: String,
        #[arg(value_parser = ["stop", "pause", "resume"])]
        action: String,
    },
}

#[derive(Subcommand)]
enum RecordCmd {
    Start {
        session_id: String,
        /// Begin an empty recording, or continue the last one of the session [default: new]
        #[arg(long, value_parser = ["new", "append"])]
        mode: Option<String>,
    },
    /// Show the recording in progress without stopping it
    Get { session_id: String },
    /// Stop and print the steps as a scenario
    Stop {
        session_id: String,
        /// Also save them on the server under this name
        #[arg(long)]
        save: Option<String>,
    },
}

/// Adds the output option --json to every command except `send`, whose --json is the payload.
/// Before the command it works for all of them.
fn with_output_option(command: Command) -> Command {
    let command = if command.get_name() == "send" {
        command
    } else {
        command.arg(
            Arg::new("json_output")
                .long("json")
                .action(ArgAction::SetTrue)
                .help("Print the answer of the server as JSON"),
        )
    };
    command.mut_subcommands(with_output_option)
}

fn json_output(matches: &ArgMatches) -> bool {
    matches!(matches.try_get_one::<bool>("json_output"), Ok(Some(true)))
        || matches
            .subcommand()
            .is_some_and(|(_, sub)| json_output(sub))
}

fn main() -> ExitCode {
    let matches = with_output_option(Cli::command()).get_matches();
    let json = json_output(&matches);
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let format = match cli.output_format {
        Some(format) if json && format != OutputFormat::Json => {
            let message = "--json is the same as --output-format json; give one of them";
            let conflict = clap::error::ErrorKind::ArgumentConflict;
            Cli::command().error(conflict, message).exit()
        }
        Some(format) => format,
        None if json => OutputFormat::Json,
        None => OutputFormat::Text,
    };
    match run(cli, format) {
        Ok(code) => code,
        Err(Error(error)) => {
            let text = if format == OutputFormat::Text {
                describe_error(&error)
            } else {
                error.to_string()
            };
            let _ = writeln!(io::stderr(), "{text}");
            exit_code(&error).into()
        }
    }
}

fn describe_error(error: &Value) -> String {
    let text = |key: &str| error[key].as_str().unwrap_or_default().to_owned();
    let field = error["field"].as_str().map(|f| format!(" ({f})"));
    let details = &error["details"];
    let progress = details
        .get("requested")
        .map(|requested| format!(" (after sending {} of {requested})", details["sent"]));
    format!(
        "error: {}{}: {}{}",
        text("code"),
        field.unwrap_or_default(),
        printable(&text("message")),
        progress.unwrap_or_default()
    )
}

/// Stays readable next to JSON on standard output.
fn warn(message: &str) {
    let _ = writeln!(io::stderr(), "warning: {}", printable(message));
}

fn file_error(path: &Path, error: impl std::fmt::Display) -> Error {
    Error::new("file", format!("{}: {error}", path.display()))
}

fn read_scenario(path: &Path) -> Result<Value> {
    let bytes = fs::read(path).map_err(|e| file_error(path, e))?;
    // Windows editors like to start files with a byte order mark.
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let mut scenario: Value = serde_json::from_slice(bytes).map_err(|e| file_error(path, e))?;
    if !scenario["steps"].is_array() {
        return Err(file_error(path, "not a scenario: there are no steps"));
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    if scenario["name"].as_str().is_none() {
        scenario["name"] = stem.into_owned().into();
    }
    Ok(scenario)
}

/// Windows editors like to start files with a byte order mark, which no parser wants.
fn read_text(path: &Path) -> Result<String> {
    let text = fs::read_to_string(path).map_err(|e| file_error(path, e))?;
    Ok(text
        .strip_prefix('\u{feff}')
        .map(str::to_owned)
        .unwrap_or(text))
}

/// `NAME[=DIRECTION][,type=T][,qos=P][,pub-qos=P][,sub-qos=P]`; `qos` is for topics without one.
fn topic_choice(text: &str, qos: Option<&str>) -> Result<Value> {
    let mut parts = text.split(',');
    let first = parts.next().unwrap_or_default();
    let (name, direction) = first.split_once('=').unwrap_or((first, "both"));
    let wrong = |message: String| Error::argument("topic", format!("--topic {text}: {message}"));
    if name.trim().is_empty() {
        return Err(wrong("the name is missing".into()));
    }
    if !["publish", "subscribe", "both"].contains(&direction) {
        let message = format!("'{direction}' is not publish, subscribe or both");
        return Err(wrong(message));
    }
    let mut choice = json!({"topic": name, "direction": direction});
    if let Some(qos) = qos {
        choice["qos"] = qos.into();
    }
    for part in parts {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let field = match key {
            "type" => "type",
            "qos" => "qos",
            "pub-qos" => "publish_qos",
            "sub-qos" => "subscribe_qos",
            _ => {
                let message = format!("'{key}' is not type, qos, pub-qos or sub-qos");
                return Err(wrong(message));
            }
        };
        choice[field] = value.into();
    }
    Ok(choice)
}

/// Unset options are not part of a request: null would be a value there.
fn without_nulls(mut value: Value) -> Value {
    if let Value::Object(fields) = &mut value {
        fields.retain(|_, value| !value.is_null());
    }
    value
}

/// A local file with its content, else the name for the server to look up.
fn documents(files: &[PathBuf]) -> Result<Vec<Value>> {
    let read = |path: &PathBuf| {
        if !path.is_file() {
            return Ok(json!({"name": path}));
        }
        let content = read_text(path)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Ok(json!({"name": name, "content": content}))
    };
    files.iter().map(read).collect()
}

/// The tool and the arguments a command stands for. `serve` and `mcp` are handled before.
fn request(command: Cmd) -> Result<(&'static str, Value)> {
    Ok(match command {
        Cmd::Serve { .. } | Cmd::Mcp | Cmd::Watch { .. } => unreachable!("not requests"),
        Cmd::Status => ("get_status", json!({})),
        Cmd::Health => ("get_health", json!({})),
        Cmd::Firewall => ("get_firewall", json!({})),
        Cmd::Interfaces => ("list_interfaces", json!({})),
        Cmd::Env(EnvCmd::Get) => ("get_environment", json!({})),
        Cmd::Env(EnvCmd::Set {
            preset,
            mode,
            environment,
            transport,
            bind_host,
            bind_port,
            target_host,
            target_port,
            interface,
            advertised_address,
            multicast,
            multicast_group,
            unicast_peers,
            dds_domain,
            dds_discovery,
            dds_data_port,
            docker_network,
            k8s_namespace,
            k8s_service_dns,
            k8s_pod_ip,
            k8s_multus_network,
            mtu,
            clear,
        }) => (
            "set_environment",
            json!({
                "preset": preset,
                "mode": mode,
                "environment": environment,
                "transport": transport,
                "bind_host": bind_host,
                "bind_port": bind_port,
                "target_host": target_host,
                "target_port": target_port,
                "interface": interface,
                "advertised_address": advertised_address,
                "multicast_enabled": multicast,
                "multicast_group": multicast_group,
                "unicast_peers": unicast_peers,
                "dds_domain": dds_domain,
                "dds_discovery": dds_discovery,
                "dds_data_port": dds_data_port,
                "docker_network_mode": docker_network,
                "k8s_namespace": k8s_namespace,
                "k8s_service_dns": k8s_service_dns,
                "k8s_pod_ip": k8s_pod_ip,
                "k8s_multus_network": k8s_multus_network,
                "mtu": mtu,
                "clear_fields": (!clear.is_empty()).then_some(clear),
            }),
        ),
        Cmd::Env(EnvCmd::Reset { preset }) => ("reset_environment", json!({"preset": preset})),
        Cmd::Session(SessionCmd::Create {
            transport,
            role,
            target,
            bind,
            multicast,
            interface,
            broadcast,
            documents: files,
            topics,
            domain,
            local_only,
            advertised_address,
            multicast_enabled,
            multicast_group,
            unicast_peers,
            discovery_port,
            data_port,
            mtu,
            framing,
            xml,
            xml_file,
            qos,
            participant,
            writer,
            reader,
        }) => {
            let xml_content = xml_file.map(|path| read_text(&path)).transpose()?;
            let dds = transport == "dds";
            // What is not given comes from the environment of the server.
            let mut network = without_nulls(json!({
                "advertised_address": advertised_address,
                "multicast_enabled": multicast_enabled, "multicast_group": multicast_group,
                "unicast_peers": unicast_peers, "discovery_port": discovery_port,
                "data_port": data_port, "mtu": mtu,
            }));
            let given = network.as_object().and_then(|n| n.keys().next().cloned());
            if let (false, Some(name)) = (dds, given) {
                let option = name.replace('_', "-");
                let message = format!("--{option} is only for --transport dds");
                return Err(Error::argument(&name, message));
            }
            if let (true, Some(interface)) = (dds, &interface) {
                network["interface"] = interface.as_str().into();
            }
            let network = Some(network).filter(|n| n.as_object().is_some_and(|n| !n.is_empty()));
            let interface = interface.filter(|_| !dds);
            if !topics.is_empty() {
                let topics: Result<Vec<_>> = topics
                    .iter()
                    .map(|topic| topic_choice(topic, qos.as_deref()))
                    .collect();
                let args = json!({
                    "transport": transport, "documents": documents(&files)?, "domain": domain,
                    "local_only": local_only.then_some(true), "topics": topics?,
                    "network": network,
                });
                return Ok(("create_session", args));
            }
            let args = json!({
                "network": network,
                "transport": transport, "role": role, "target": target, "bind": bind,
                "multicast": multicast, "framing": framing, "xml": xml,
                "xml_content": xml_content, "qos": qos, "participant": participant,
                "writer": writer, "reader": reader, "interface": interface,
                "broadcast": broadcast.then_some(true),
            });
            ("create_session", args)
        }
        Cmd::Sample(SampleCmd::List) => ("list_samples", json!({})),
        Cmd::Sample(SampleCmd::Start { id, partner_only }) => (
            "start_sample",
            json!({"id": id, "partner_only": partner_only}),
        ),
        Cmd::Sample(SampleCmd::Stop { id }) => ("stop_sample", json!({"id": id})),
        Cmd::Dds(DdsCmd::Documents { files }) => (
            "read_dds_documents",
            json!({"documents": documents(&files)?}),
        ),
        Cmd::Session(SessionCmd::List) => ("list_sessions", json!({})),
        Cmd::Session(SessionCmd::Get { session_id }) => {
            ("get_session", json!({"session_id": session_id}))
        }
        Cmd::Session(SessionCmd::Topics { session_id }) => {
            ("get_topics", json!({"session_id": session_id}))
        }
        Cmd::Session(SessionCmd::Close {
            session_id,
            keep_log,
        }) => (
            "close_session",
            json!({"session_id": session_id, "keep_log": keep_log}),
        ),
        Cmd::Send {
            session_id,
            payload,
            to,
            req_id,
            repeat,
            interval_ms,
        } => {
            let mut args = payload.content.args()?;
            args["session_id"] = session_id.into();
            args["checksum"] = payload.checksum.into();
            args["to"] = to.into();
            args["req_id"] = req_id.into();
            args["repeat"] = repeat.into();
            args["interval_ms"] = interval_ms.into();
            ("send", args)
        }
        Cmd::Frames {
            session_id,
            after,
            filter,
            limit,
            wait_ms,
            all,
        } => (
            "get_frames",
            json!({
                "session_id": session_id, "after": after, "filter": filter,
                "limit": limit, "wait_ms": wait_ms, "all": all.then_some(true),
            }),
        ),
        Cmd::Dissect { session_id, seq } => (
            "dissect_frame",
            json!({"session_id": session_id, "seq": seq}),
        ),
        Cmd::Filter { filter } => ("check_filter", json!({"filter": filter})),
        Cmd::Packet(PacketCmd::Build { content, checksum }) => {
            let mut args = Content::from(content).args()?;
            args["checksum"] = checksum.into();
            ("build_packet", args)
        }
        Cmd::Packet(PacketCmd::Checksum { content, algorithm }) => {
            let mut args = Content::from(content).args()?;
            args["algorithm"] = algorithm.into();
            ("compute_checksum", args)
        }
        Cmd::Dds(DdsCmd::Schema {
            xml,
            participant,
            writer,
        }) => {
            let path = Path::new(&xml);
            let mut args = if path.is_file() {
                let source = path.file_name().unwrap_or_default().to_string_lossy();
                json!({"xml": read_text(path)?, "source": source})
            } else {
                json!({"file": xml})
            };
            args["participant"] = participant.into();
            args["writer"] = writer.into();
            ("get_dds_schema", args)
        }
        Cmd::Scenario(ScenarioCmd::List) => ("list_scenarios", json!({})),
        Cmd::Scenario(ScenarioCmd::Get { name }) => ("get_scenario", json!({"name": name})),
        Cmd::Scenario(ScenarioCmd::Save { file, name }) => {
            let mut scenario = read_scenario(&file)?;
            if let Some(name) = name {
                scenario["name"] = name.into();
            }
            ("save_scenario", scenario)
        }
        Cmd::Scenario(ScenarioCmd::Delete { name }) => ("delete_scenario", json!({"name": name})),
        Cmd::Scenario(ScenarioCmd::Run {
            session_id,
            scenario,
            timeout_ms,
            no_wait,
        }) => {
            let path = Path::new(&scenario);
            let mut args = if path.is_file() {
                read_scenario(path)?
            } else {
                json!({"scenario": scenario})
            };
            args["session_id"] = session_id.into();
            args["wait_ms"] = if no_wait {
                0
            } else {
                timeout_ms.unwrap_or(u64::MAX)
            }
            .into();
            ("run_scenario", args)
        }
        Cmd::Scenario(ScenarioCmd::Runs { session }) => ("list_runs", json!({"session": session})),
        Cmd::Scenario(ScenarioCmd::RunGet { run_id, wait_ms }) => {
            ("get_run", json!({"run_id": run_id, "wait_ms": wait_ms}))
        }
        Cmd::Scenario(ScenarioCmd::RunControl { run_id, action }) => {
            ("control_run", json!({"run_id": run_id, "action": action}))
        }
        Cmd::Record(RecordCmd::Start { session_id, mode }) => (
            "start_recording",
            json!({"session_id": session_id, "mode": mode}),
        ),
        Cmd::Record(RecordCmd::Get { session_id }) => {
            ("get_recording", json!({"session_id": session_id}))
        }
        Cmd::Record(RecordCmd::Stop { session_id, .. }) => {
            ("stop_recording", json!({"session_id": session_id}))
        }
        Cmd::Stats { session_id } => ("get_stats", json!({"session_id": session_id})),
        Cmd::Export {
            session_id,
            format,
            after,
            filter,
            bom,
            ..
        } => {
            if bom && format != "csv" {
                return Err(Error::argument("bom", "--bom is only for --format csv"));
            }
            (
                "export_log",
                json!({
                    "session_id": session_id, "format": format, "after": after,
                    "filter": filter, "bom": bom.then_some(true),
                }),
            )
        }
    })
}

fn run(cli: Cli, format: OutputFormat) -> Result<ExitCode> {
    let token = cli.token.filter(|token| !token.trim().is_empty());
    // A variable set to nothing counts as not set, as it does for the server.
    let url = Some(cli.url.trim()).filter(|url| !url.is_empty());
    let timeout = cli.http_timeout_ms.map(Duration::from_millis);
    let client = Client::with_timeout(url.unwrap_or(DEFAULT_URL), token.clone(), timeout);
    let io_error = |e: io::Error| Error::new("io", e.to_string());
    match cli.command {
        Cmd::Serve {
            addr,
            allow_remote,
            allowed_hosts,
            data_dir,
            no_auth,
        } => {
            let options = sf_web::config::ServeOptions {
                address: addr,
                token,
                allow_remote,
                allowed_hosts: Some(allowed_hosts),
                data_dir,
                no_auth,
            };
            let config = sf_web::config::Config::load_with_options(options).map_err(io_error)?;
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(io_error)?;
            runtime.block_on(sf_web::serve(config)).map_err(io_error)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Mcp => {
            mcp::serve(&client, io::stdin().lock(), io::stdout()).map_err(io_error)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Watch {
            session_id,
            after,
            filter,
            count,
            timeout_ms,
            reconnect,
        } => {
            let (id, filter) = (client::encode(&session_id), client::encode(&filter));
            let watch = Watch {
                path: format!("/sessions/{id}/events?after={after}&filter={filter}"),
                as_json: format != OutputFormat::Text,
                count,
                timeout: timeout_ms.map(Duration::from_millis),
                reconnect,
            };
            watch.run(&client).map(|()| ExitCode::SUCCESS)
        }
        command => execute(&client, command, format),
    }
}

/// A command that is one request.
fn execute(client: &Client, command: Cmd, format: OutputFormat) -> Result<ExitCode> {
    let output = match &command {
        Cmd::Export { output, .. } => output.clone(),
        _ => None,
    };
    let save = match &command {
        Cmd::Record(RecordCmd::Stop { save, .. }) => save.clone(),
        _ => None,
    };
    // Whoever asked not to wait is not surprised that the run goes on.
    let waited = matches!(
        &command,
        Cmd::Scenario(ScenarioCmd::Run { no_wait: false, .. })
    );
    let (name, args) = request(command)?;
    let answer = call(client, name, args)?;
    if ["stop_recording", "get_recording"].contains(&name) && answer["missed"].as_u64() > Some(0) {
        warn(&format!("{} messages were not recorded", answer["missed"]));
    }
    // JSON output has the count in its page, lines have no place for it.
    let paged = name == "get_frames" && format != OutputFormat::Json;
    if paged && answer["missed"].as_u64() > Some(0) {
        let missed = &answer["missed"];
        warn(&format!(
            "{missed} earlier messages are no longer available"
        ));
    }
    if name == "get_status" && answer["same_version"] == false {
        warn(&format!(
            "the server is version {}, this is {}; some functions may be missing",
            show(&answer["version"]),
            show(&answer["client_version"])
        ));
    }
    for warning in answer["warnings"].as_array().into_iter().flatten() {
        if name == "set_environment" {
            warn(warning.as_str().unwrap_or_default());
        }
    }
    if let Some(name) = &save {
        let scenario = json!({"name": name, "proto": answer["proto"], "steps": answer["steps"]});
        call(client, "save_scenario", scenario).inspect_err(|_| {
            // The recording is over, so this is the only copy of the steps.
            print(&answer.to_string());
        })?;
    }
    let text = match (&answer, format) {
        (Value::String(text), _) => text.clone(),
        (answer, OutputFormat::Ndjson) => json_lines(name, answer),
        (answer, OutputFormat::Json) => answer.to_string(),
        (answer, OutputFormat::Text) if name == "export_log" => answer.to_string(),
        (answer, OutputFormat::Text) => describe(name, answer),
    };
    if let Some(path) = output {
        fs::write(&path, text).map_err(|e| file_error(&path, e))?;
    } else {
        print(&text);
    }
    let code = match answer["status"].as_str() {
        _ if !["run_scenario", "get_run"].contains(&name) => 0,
        Some("failed" | "stopped") => 1,
        Some("running" | "paused") if waited => TIMED_OUT,
        _ => 0,
    };
    Ok(code.into())
}

/// The items of a list on a line each, anything else on one line.
fn json_lines(tool: &str, answer: &Value) -> String {
    let list = match tool {
        "list_interfaces" | "export_log" => answer,
        "list_sessions" => &answer["sessions"],
        "get_frames" => &answer["frames"],
        "list_samples" => &answer["samples"],
        "list_scenarios" => &answer["scenarios"],
        "list_runs" => &answer["runs"],
        "compute_checksum" => &answer["checksums"],
        _ => &Value::Null,
    };
    match list {
        Value::Array(items) => {
            let lines: Vec<_> = items.iter().map(Value::to_string).collect();
            lines.join("\n")
        }
        _ => answer.to_string(),
    }
}

struct Watch {
    path: String,
    as_json: bool,
    count: Option<u64>,
    timeout: Option<Duration>,
    reconnect: bool,
}

/// First wait before connecting again; it doubles up to the longest.
const RECONNECT: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

impl Watch {
    /// Prints events until the session ends, which is a failure unless somebody closed it, or
    /// until the count or the time is reached.
    fn run(&self, client: &Client) -> Result<()> {
        // Being stopped by the user is the normal end. The lock keeps the last line whole.
        std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let stopped = runtime.map(|runtime| runtime.block_on(tokio::signal::ctrl_c()));
            if let Ok(Ok(())) = stopped {
                let _out = io::stdout().lock();
                std::process::exit(0);
            }
        });
        if let Some(timeout) = self.timeout {
            // Reading blocks until something comes, so the end has to come from elsewhere too.
            let counted = self.count.is_some();
            std::thread::spawn(move || {
                std::thread::sleep(timeout);
                let _out = io::stdout().lock();
                std::process::exit(if counted { TIMED_OUT.into() } else { 0 });
            });
        }
        let (mut last, mut seen, mut connected) = (None::<String>, 0, false);
        let mut pause = RECONNECT;
        loop {
            let (mut reason, mut unread) = (None, false);
            let from = last.clone();
            let result = client.events(&self.path, from.as_deref(), |event, id, mut data| {
                (connected, pause) = (true, RECONNECT);
                if let Some(id) = id {
                    last = Some(id.to_owned());
                }
                let closed = event == "closed";
                if closed {
                    reason = data["reason"].as_str().map(str::to_owned);
                }
                let line = if self.as_json {
                    data["event"] = event.into();
                    data.to_string()
                } else {
                    describe_event(event, &data)
                };
                let mut out = io::stdout().lock();
                let written = writeln!(out, "{line}").and_then(|()| out.flush());
                if event == "frame" {
                    seen += 1;
                }
                // Such as `head` that has seen enough.
                unread = written.is_err();
                !closed && !unread && !self.count.is_some_and(|n| seen >= n)
            });
            match (result, reason) {
                (Ok(()), Some(reason)) => return Err(Error::new("session_failed", reason)),
                (Ok(()), None) if !unread && self.count.is_some_and(|n| seen < n) => {
                    let message = format!("the session ended after {seen} messages");
                    return Err(Error::new("session_closed", message));
                }
                (Ok(()), None) => return Ok(()),
                (Err(error), _) => {
                    // A server that was never there is more likely a wrong address.
                    let broken = error.0["code"] == "unreachable" || error.0["code"] == "timeout";
                    if !self.reconnect || !connected || !broken {
                        return Err(error);
                    }
                    warn(&format!(
                        "connection lost, trying again in {} ms",
                        pause.as_millis()
                    ));
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(RECONNECT_MAX);
                }
            }
        }
    }
}

/// Messages look as in `frames`, everything else is marked with `#`.
fn describe_event(event: &str, data: &Value) -> String {
    let text = |value: &Value| printable(value.as_str().unwrap_or_default());
    match event {
        "frame" => frame_line(data),
        "missed" => format!(
            "# {} earlier messages are no longer available",
            data["missed"]
        ),
        "closed" if data["reason"].is_null() => "# closed".to_owned(),
        "closed" => format!("# closed: {}", text(&data["reason"])),
        _ => {
            let status = &data["status"];
            let detail = &status["detail"];
            let detail = match detail.get("peer") {
                Some(peer) => text(peer),
                None if detail.is_string() => text(detail),
                None => printable(&detail.to_string()),
            };
            format!("# {} {detail}", text(&status["state"]))
        }
    }
}

fn show(value: &Value) -> String {
    match value {
        Value::String(text) => printable(text),
        Value::Null => "-".to_owned(),
        other => other.to_string(),
    }
}

fn columns(value: &Value, names: &[&str]) -> String {
    let cells: Vec<_> = names.iter().map(|name| show(&value[name])).collect();
    cells.join("\t")
}

fn frame_line(frame: &Value) -> String {
    let refused = !frame["reason"].is_null();
    let content = if refused { "reason" } else { "text" };
    columns(frame, &["seq", "dir", "peer", "size", content])
}

fn call(client: &Client, name: &str, args: Value) -> Result<Value> {
    let tools = tools::all();
    let tool = tools.iter().find(|tool| tool.name == name);
    let args = match without_nulls(args) {
        Value::Object(args) => args,
        _ => Map::new(),
    };
    let tool = tool.expect("a tool of the table");
    tools::call(client, tool, args, &tools::Patient)
}

/// A reader that stops early, such as `head`, is not a failure.
fn print(text: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    if !text.is_empty() && !text.ends_with('\n') {
        let _ = out.write_all(b"\n");
    }
}

/// Received bytes must not control the terminal.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

fn describe_documents(answer: &Value) -> String {
    let list = |name: &str| answer[name].as_array().cloned().unwrap_or_default();
    let mut lines = Vec::new();
    for topic in list("topics") {
        let domain = show(&topic["domain"]);
        lines.push(format!(
            "topic\t{}\t{domain}",
            columns(&topic, &["name", "type"])
        ));
    }
    for profile in list("qos_profiles") {
        let side = |side: &str| {
            let qos = &profile[side];
            let depth = &qos["history_depth"];
            let depth = if depth.is_null() {
                "all".to_owned()
            } else {
                depth.to_string()
            };
            format!(
                "{side}={},{},keep {depth}",
                show(&qos["reliability"]),
                show(&qos["durability"])
            )
        };
        let (publish, subscribe) = (side("publish"), side("subscribe"));
        lines.push(format!(
            "qos\t{}\t{publish}\t{subscribe}",
            show(&profile["name"])
        ));
    }
    for problem in list("problems") {
        let line = problem["line"]
            .as_u64()
            .map(|n| format!(":{n}"))
            .unwrap_or_default();
        let place = format!("{}{line}", show(&problem["document"]));
        lines.push(format!(
            "{}\t{place}\t{}",
            show(&problem["severity"]),
            show(&problem["message"])
        ));
    }
    lines.join("\n")
}

/// One line per item where that says enough, otherwise indented JSON.
fn describe(tool: &str, answer: &Value) -> String {
    let lines = |items: &Value, line: &dyn Fn(&Value) -> String| {
        let items = items.as_array().map(Vec::as_slice).unwrap_or_default();
        items.iter().map(line).collect::<Vec<_>>().join("\n")
    };
    match tool {
        "list_interfaces" => lines(answer, &|i| columns(i, &["ip", "name"])),
        "get_environment" | "set_environment" | "reset_environment" => {
            let p = &answer["profile"];
            let n = &p["network"];
            let mut parts = vec![
                format!("mode={}", show(&p["mode"])),
                format!("env={}", show(&p["environment"])),
                format!("bind={}:{}", show(&n["bind_host"]), show(&n["bind_port"])),
                format!(
                    "target={}:{}",
                    show(&n["target_host"]),
                    show(&n["target_port"])
                ),
                format!("dds_discovery={}", show(&n["dds_discovery"])),
                format!("multicast={}", show(&n["multicast_enabled"])),
            ];
            if !n["interface"].is_null() {
                parts.push(format!("iface={}", show(&n["interface"])));
            }
            if !n["k8s_multus_network"].is_null() {
                parts.push(format!("multus={}", show(&n["k8s_multus_network"])));
            }
            if !answer["effective_mtu"].is_null() {
                parts.push(format!("mtu={}", show(&answer["effective_mtu"])));
            }
            parts.join("\t")
        }
        "list_samples" => lines(&answer["samples"], &|s| {
            let state = if s["running"].is_null() {
                "stopped"
            } else {
                "running"
            };
            format!("{}\t{state}\t{}", show(&s["id"]), show(&s["about"]))
        }),
        "start_sample" => lines(&answer["sessions"], &|s| {
            columns(s, &["session_id", "role"])
        }),
        "stop_sample" if answer["stopped"] == true => "stopped".to_owned(),
        "stop_sample" => "was not running".to_owned(),
        "read_dds_documents" => describe_documents(answer),
        "create_session" => show(&answer["id"]),
        "list_sessions" => lines(&answer["sessions"], &|s| {
            let profile = &s["profile"];
            let topic = &profile["topics"][0]["topic"];
            let ends = [&profile["target"], &profile["writer"], topic, &s["local"]];
            let peer = ends.into_iter().find(|end| !end.is_null());
            let peer = peer.unwrap_or(&Value::Null);
            let (rx, tx) = (&s["stats"]["rx"], &s["stats"]["tx"]);
            let transport = show(&profile["transport"]);
            let start = columns(s, &["id", "state"]);
            format!("{start}\t{transport}\t{}\ttx={tx}\trx={rx}", show(peer))
        }),
        "get_status" => {
            let join = |list: &Value| lines(list, &show).replace('\n', ", ");
            format!(
                "HORAI {}\nclient: {}\nDDS backend: {}\nactive sessions: {}\ncapabilities: {}",
                show(&answer["version"]),
                show(&answer["client_version"]),
                show(&answer["dds_backend"]),
                answer["active_sessions"],
                join(&answer["capabilities"])
            )
        }
        "list_runs" => lines(&answer["runs"], &|r| {
            columns(
                r,
                &[
                    "run_id",
                    "status",
                    "session",
                    "passed",
                    "failed",
                    "elapsed_ms",
                    "name",
                    "error",
                ],
            )
        }),
        "send" if answer.get("sent").is_some() => format!(
            "sent {} messages (#{} to #{})",
            answer["sent"], answer["first_seq"], answer["last_seq"]
        ),
        "send" => format!("sent #{} ({} bytes)", answer["seq"], answer["size"]),
        "get_frames" => lines(&answer["frames"], &frame_line),
        "check_filter" => "valid".to_owned(),
        "build_packet" => show(&answer["hex"]),
        "compute_checksum" => lines(&answer["checksums"], &|c| columns(c, &["algorithm", "hex"])),
        "list_scenarios" => lines(&answer["scenarios"], &|s| show(&s["name"])),
        "save_scenario" => format!("saved {}", show(&answer["name"])),
        "delete_scenario" => format!("deleted {}", show(&answer["deleted"])),
        "start_recording" => "recording".to_owned(),
        "stop_recording" | "get_recording" => {
            let scenario = without_nulls(json!({
                "name": "recording", "proto": answer["proto"], "steps": answer["steps"],
            }));
            serde_json::to_string_pretty(&scenario).unwrap_or_default()
        }
        // The id is what the next command needs.
        "run_scenario" | "get_run" | "control_run"
            if answer["status"] == "running" || answer["status"] == "paused" =>
        {
            columns(answer, &["run_id", "status", "passed", "failed"])
        }
        "get_health" => columns(answer, &["status", "version"]),
        "run_scenario" | "get_run" | "control_run" => {
            let steps = lines(&answer["steps"], &|s| {
                let number = s["index"].as_u64().unwrap_or(0) + 1;
                let (status, ms) = (show(&s["status"]), &s["elapsed_ms"]);
                let error = s["error"].as_str().map(|e| format!("\t{}", printable(e)));
                format!("#{number}\t{status}\t{ms} ms{}", error.unwrap_or_default())
            });
            let (status, passed, failed) = (
                show(&answer["status"]),
                &answer["passed"],
                &answer["failed"],
            );
            format!("{steps}\n{status}: {passed} passed, {failed} failed")
        }
        _ => serde_json::to_string_pretty(answer).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_means_the_output_except_in_send() {
        let command = || with_output_option(Cli::command());
        command().debug_assert();
        for (line, output) in [
            ("horai interfaces", false),
            ("horai interfaces --json", true),
            ("horai --json interfaces", true),
            ("horai session list --json", true),
            ("horai send s --json {}", false),
            ("horai --json send s --json {}", true),
        ] {
            let matches = command().try_get_matches_from(line.split(' ')).unwrap();
            assert_eq!(json_output(&matches), output, "{line}");
            let cli = Cli::from_arg_matches(&matches).unwrap();
            if let Cmd::Send { payload, .. } = cli.command {
                assert_eq!(payload.content.json.as_deref(), Some("{}"));
            }
        }
        for wrong in ["horai send s", "horai send s --text a --hex 00", "horai"] {
            assert!(command().try_get_matches_from(wrong.split(' ')).is_err());
        }
    }

    #[test]
    fn topics_carry_type_and_qos_for_each_direction() {
        let choice = |text: &str, qos| topic_choice(text, qos).map_err(|e| e.0["field"].clone());
        assert_eq!(
            choice("Order", None).unwrap(),
            json!({"topic": "Order", "direction": "both"})
        );
        assert_eq!(
            choice(
                "Order=both,type=T::Order,pub-qos=L::A,sub-qos=",
                Some("L::B")
            )
            .unwrap(),
            json!({"topic": "Order", "direction": "both", "type": "T::Order", "qos": "L::B",
                "publish_qos": "L::A", "subscribe_qos": ""})
        );
        assert_eq!(
            choice("Order=publish,qos=L::A", Some("L::B")).unwrap()["qos"],
            "L::A"
        );
        for wrong in ["", "=publish", "Order=send", "Order,reliable=yes"] {
            assert_eq!(choice(wrong, None).unwrap_err(), "topic", "{wrong}");
        }
    }

    #[test]
    fn received_text_cannot_control_the_terminal() {
        assert_eq!(printable("a\u{1b}[2J한\n"), "a\\u{1b}[2J한\\n");
    }
}
