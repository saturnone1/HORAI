# HORAI

[한국어](README.ko.md) · **English**

> **HORAI** (formerly *Signal Forge*) — named after the Greek goddesses of order, seasons, and the rhythmic flow of time (*Eunomia, Dike, Eirene*). A communication-test workbench for publishing, subscribing, dissecting, and automating messages across TCP, UDP, RTI Connext DDS, and future MAK RTI (HLA). The legacy .NET application remains in [`legacy/`](legacy/README.md).

![Rust](https://img.shields.io/badge/Rust-rewrite%20in%20progress-B7410E)
![RTI Connext DDS](https://img.shields.io/badge/RTI%20Connext%20DDS-7.3.1-0F6CBD)
![Legacy](https://img.shields.io/badge/legacy-.NET%209%20%2B%20Blazor-512BD4)

## Status

| Part | State |
|---|---|
| `crates/sf-core` | Transport trait, capabilities, message envelope, framing and codecs |
| `crates/sf-tcp` | Client and server, tested over loopback |
| `crates/sf-udp` | Unicast and multicast, tested over loopback |
| `crates/sf-dds` | Uses the Connext C API directly, without DDSClient. Types, topics and QoS come from XML with no code generation. One publish/subscribe round trip verified on Windows; needs the `connext` feature |
| MAK RTI (HLA) | Deferred until a MAK RTI installation is available; design only |
| Web UI (`crates/sf-web`) | `cargo run -p sf-web` — Leptos web workbench with NIC selector, TCP framing / UDP MTU / DDS XML field form, ComAnalyzer HEX↔ASCII & Packet Builder with checksums, Wireshark 3-pane dissector & display filter, scenario builder/runner/recorder, and interactive tutorial tour |
| CLI and MCP server (`crates/horai-cli`) | `horai` — server start, command line and MCP server for AI agents, all on top of `/api/v1` |

Design: [`docs/02-design.md`](docs/02-design.md) · Parity checklist: [`docs/01-legacy-analysis.md`](docs/01-legacy-analysis.md) (both Korean)

## Quick start (Rust)

No commercial SDK is needed for the default build.

```sh
cargo test --workspace
cargo test -p sf-udp -- --ignored   # multicast; depends on the network setup
```

With RTI Connext DDS and a C compiler (MSVC on Windows) installed, set the paths for the current shell only:

```powershell
$env:NDDSHOME = 'C:\path\to\rti_connext_dds-7.3.1'
$env:PATH = "$env:NDDSHOME\lib\x64Win64VS2017;$env:PATH"
cargo test -p sf-dds --features connext
```

### HTTP API (`/api/v1`)

Everything the browser UI does is available over HTTP. The UI, scripts and AI agents watch and drive the same sessions.

```sh
cargo run -p sf-web        # http://127.0.0.1:3210, prints where the token file is
AUTH="Authorization: Bearer $(cat <token file>)"; API=http://127.0.0.1:3210/api/v1
curl -H "$AUTH" $API/sessions -d '{"transport":"udp","bind":"127.0.0.1:0","target":"127.0.0.1:9001"}'
curl -H "$AUTH" $API/sessions/<id>/send -d '{"req_id":"a1","text":"PING"}'
curl -H "$AUTH" -N "$API/sessions/<id>/events?filter=rx"
```

The endpoints are listed in [`README.ko.md`](README.ko.md) and in `crates/sf-web/src/api.rs`. Errors are always `{"code","message","field","retryable"}`, some with `details`.

| Variable | Meaning |
|---|---|
| `HORAI_ADDR` | Address and port, `127.0.0.1:3210` by default; loopback only |
| `HORAI_API_TOKEN` | Sets the token. Otherwise the file `api-token` is created in the data directory |
| `HORAI_NO_AUTH=1` | Turns the token check off. Host and Origin are still checked |
| `HORAI_DATA_DIR` | Where the token and the scenarios are kept |

### Command line (`horai`)

`horai` starts the server and controls a running one. Every command is one call to `/api/v1`, so sessions opened here also show up in the browser.

```sh
cargo install --path crates/horai-cli   # or: cargo run -p horai-cli -- <command>
horai serve                             # browser UI and API on http://127.0.0.1:3210

ID=$(horai session create --transport udp --bind 127.0.0.1:0 --target 127.0.0.1:9001)
horai send $ID --text PING              # or --hex "02 03", --json '{"id":7}', --blocks '[...]'
horai frames $ID --filter 'rx && payload contains "PONG"' --wait-ms 2000
horai watch $ID --filter rx             # prints messages as they come, until Ctrl+C
horai send $ID --text PING --repeat 10 --interval-ms 200
horai dissect $ID 1
horai scenario run $ID test.json        # a file or a saved name; exit code 1 unless it passes
horai scenario runs                     # running and past runs
horai record start $ID                  # ... traffic ...; --mode append continues the last one
horai record stop $ID --save smoke
horai export $ID --format csv -o log.csv
horai session close $ID
```

Other sessions:

```sh
horai session create --transport tcp --role server --bind 0.0.0.0:9000        # accepts clients
horai session create --transport udp --bind 0.0.0.0:5000 --target 239.1.2.3:5000 --multicast 239.1.2.3
horai session create --transport dds --xml-file app.xml --qos Lib::Reliable \
  --participant Lib::Node --writer Pub::W --reader ""
```

What a TCP server sends goes to all clients, or to one of the `peers` in `session get` with `--to`. `--qos` replaces the QoS of the writer and the reader with a profile of the XML. `--xml-file` also takes an `.idl` file, `--xml` any schema file on the server.

There are also `status`, `interfaces`, `session list|get`, `filter`, `packet build|checksum`, `dds schema`, `scenario list|get|save|delete` and `stats`; see `horai <command> --help`, which has examples for `--blocks` and scenario files.

- `--url` (`HORAI_URL`) picks the server. `--token` (`HORAI_API_TOKEN`) is only needed when the server does not run as the same user on this machine; otherwise the saved token is used.
- `--json` prints the server's answer as JSON. With `send` put it first, `horai --json send ...`, because there `--json` is the payload.
- Exit codes: 0 success, 1 failure (including a failed scenario), 2 wrong usage. Errors go to stderr.

### MCP server (`horai mcp`)

`horai mcp` offers the same functions to AI agents as MCP tools over stdin and stdout. It is a client too: start `horai serve` first.

```sh
claude mcp add horai -- horai mcp       # Claude Code
codex mcp add horai -- horai mcp        # Codex
```

Antigravity, Claude Desktop and others with an `mcpServers` file:

```json
{ "mcpServers": { "horai": { "command": "horai", "args": ["mcp"] } } }
```

OpenCode (`opencode.json`):

```json
{ "mcp": { "horai": { "type": "local", "command": ["horai", "mcp"], "enabled": true } } }
```

Use the full path of the executable if `horai` is not on the `PATH`. For another server address add `"env": { "HORAI_URL": "..." }` (OpenCode: `environment`).

## Legacy application (.NET)

The full guide, including Docker, Kubernetes and integration tests, is in [`legacy/README.md`](legacy/README.md).

- **Message modules** — choose among built C# modules; drop a module DLL plus its exact contract XML into `modules/` and restart, no Signal Forge rebuild. Mismatched DLL/XML or duplicate module names fail startup.
- **Topics and QoS** — select name, message type, publish/subscribe direction and QoS profile in the UI; edit the external `qos_profiles.xml` without rebuilding. Existing sessions keep their original settings; saved changes apply to new sessions.
- **Profiles** — import/export `connection.json`; versioned profile storage (`data/dds-profiles.json` plus per-version connection, QoS and contract snapshots) with revision-based conflict detection across browsers.
- **Honest latency** — latency is shown only when RTI provides the source timestamp; the UI history keeps the last 50 events per session while counters track all received events.
- **Air-gapped deployment** — Docker Compose (`legacy/deploy/compose.yaml`) and a Kubernetes bundle with an offline install script (`legacy/k8s/`).

```mermaid
flowchart LR
  browser[Browser] --> ui[Blazor + MudBlazor UI]
  ui --> svc[Session / profile services]
  svc --> core[DDSClient Core]
  mods[modules/<br/>DLL + contract XML] --> core
  qos[qos_profiles.xml] --> core
  core --> rti[(RTI Connext DDS 7.3.1)]
  svc --> store[(data/ profiles)]
```

It needs the .NET 9 SDK, a [DDSClient](https://github.com/saturnone1/DDSClient) checkout next to this repository with its generated modules built, and RTI Connext DDS 7.3.1. The RTI NuGet packages are not in the repository; copy them from your installation first.

```powershell
cd legacy
Copy-Item "C:\Program Files\rti_connext_dds-7.3.1\lib\dotnet\Rti.ConnextDds*.nupkg" rti\nupkg\
dotnet build .\ASAP.csproj --configuration Release
dotnet run --project .\ASAP.csproj
```

## License

No license file is present in this repository, so all rights are reserved by the owner by default. RTI Connext DDS, MudBlazor and other packages keep their own licenses; license files, private keys and real user data are not part of the source bundle.
