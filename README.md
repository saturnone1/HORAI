# HORAI

[한국어](README.ko.md) · **English**

> **HORAI** (formerly *Signal Forge*) — named after the Greek goddesses of order, seasons, and the rhythmic flow of time (*Eunomia, Dike, Eirene*). A web-based workbench for **DDS/RTPS, TCP and UDP**: publish and subscribe to messages, run step-by-step scenarios, record and dissect traffic — from a local browser, CLI or MCP server.
>
> DDS runs on the open-source, pure-Rust [`dust_dds`](https://crates.io/crates/dust_dds) (DDSI-RTPS), so no commercial SDK is needed; RTI Connext DDS is an optional build feature. The former .NET application is kept on the [`archive/old-ui`](https://github.com/saturnone1/HORAI/tree/archive/old-ui) branch.

![Rust](https://img.shields.io/badge/Rust-rewrite%20in%20progress-B7410E)
![DDS](https://img.shields.io/badge/DDS-dust__dds%200.13%20%28DDSI--RTPS%29-0F6CBD)

[![HORAI main workbench — live DDS/RTPS sample and scenario](docs/screens/10-main-dds-workbench.png)](docs/screens/10-main-dds-workbench.png)
<sub>Main view: live DDS/RTPS `dds-robot/robot` sample on domain 20 (`RobotState` publish, `RobotOrder` subscribe), a passed 6-step scenario, and a nested sample detail view with source time, Writer GUID and instance state.</sub>

## At a glance

- **One browser workbench, three protocols** — DDS/RTPS publish & subscribe, TCP client/server with framing, UDP unicast / broadcast / multicast with MTU checks.
- **DDS without code generation or a commercial SDK** — load QoS and topic/type XML documents (plus OMG IDL and ROS `.msg` for types), preview effective QoS, publish from a schema-generated form, inspect matched counts and QoS mismatches.
- **Step-based scenarios per protocol** — send / expect / delay / repeat steps (DDS: publish sample / wait / wait for sample), with save, import/export, run, pause/resume and pass/fail results.
- **Record, filter and inspect** — live message log, expression filter, CSV/JSON export, packet dissection (IPv4/UDP headers, hex payload) and connection-error diagnostics.
- **Ready to try locally** — one-click loopback samples and interactive per-protocol tutorials; Korean/English UI toggle.
- **Automatable** — the same `/api/v1` backend drives the browser UI, the `horai` CLI and the MCP server for AI agents.

## Screenshots

| **DDS / RTPS — documents, topics and scenario** | **TCP — client/server and scenario** |
| :---: | :---: |
| [![HORAI DDS workspace](docs/screens/11-dds-setup-scenario.png)](docs/screens/11-dds-setup-scenario.png) | [![HORAI TCP scenario](docs/screens/12-tcp-scenario.png)](docs/screens/12-tcp-scenario.png) |
| <sub>`robot_topics.xml` and `robot_qos.xml` loaded; `RobotState` / `RobotOrder` selected for publish & subscribe, with a saved DDS step scenario (not yet connected in this capture).</sub> | <sub>TCP client mode with a saved loopback scenario: send TEXT/JSON, expect reply and delay steps (idle, before running).</sub> |

| **UDP — datagram scenario and packet inspector** |
| :---: |
| [![HORAI UDP inspector](docs/screens/13-udp-inspector.png)](docs/screens/13-udp-inspector.png) |
| <sub>UDP scenario run: `hello all` was sent, the expected reply timed out (`1 passed / 1 failed`); the banner shows the connection-error diagnostic and the inspector shows the reconstructed IPv4/UDP frame and hex payload.</sub> |

## Why HORAI

- **Local-first**: the default build needs no commercial DDS SDK, `NDDSHOME` or license file, and the web server binds to loopback (`127.0.0.1:3210`) only. The legacy .NET deployment context included air-gapped Kubernetes and offline NuGet packages (see [`docs/01-legacy-analysis.md`](docs/01-legacy-analysis.md)).
- **Korean-first UI with English support**: the workbench strings are maintained in `ko.json` / `en.json` and can be switched in the header.
- **One backend for humans and agents**: browser, CLI and MCP all call `/api/v1`, so sessions opened in one place are visible in the others.
- **Rust workspace**: transport-agnostic core (`sf-core`) and separate TCP, UDP and DDS adapters; no WASM bundle — `sf-web` serves Leptos SSR HTML with static JS for interaction.

## Status

| Part | State |
|---|---|
| `crates/sf-core` | Transport trait, capabilities, message envelope, framing and codecs |
| `crates/sf-tcp` | Client and server, tested over loopback |
| `crates/sf-udp` | Unicast, broadcast and multicast, tested over loopback |
| `crates/sf-dds` | Open-source, pure-Rust DDSI-RTPS over UDPv4 with `dust_dds`; no SDK or native library. Reads QoS and topic/type XML documents together (plus OMG IDL and ROS `.msg` for types) with no code generation, prepares entities automatically even when no participant or writer is declared, and reports effective QoS, matched counts and QoS mismatches. Publish/subscribe round trip between two `horai` processes verified on Windows; other DDS vendors not tested. The optional `connext` feature uses the RTI Connext C API instead |
| MAK RTI (HLA) | Deferred until a MAK RTI installation is available; design only |
| Web UI (`crates/sf-web`) | `cargo run -p sf-web` — Bilingual (Korean/English) workbench with a dedicated DDS workspace (immediate QoS & topic document reading, effective QoS preview, structured nested/enum/sequence publishing form, sample details with source time/writer GUID/instance state, matched counts and QoS mismatch alerts, with byte-level tools hidden), TCP client/server + framing, UDP unicast/broadcast/multicast + MTU & real-network broadcast confirmation, one-click loopback samples for every protocol, and interactive per-protocol tutorials |
| CLI and MCP server (`crates/horai-cli`) | `horai` — server start, command line and MCP server for AI agents, all on top of `/api/v1` |

### Architecture and stack

```mermaid
flowchart LR
  browser[Browser] --> api
  cli[horai CLI / MCP] --> api
  api[sf-web<br/>/api/v1] --> app[sf-app]
  app --> tcp[sf-tcp]
  app --> udp[sf-udp]
  app --> dds[sf-dds]
  dds --> dust[(dust_dds<br/>DDSI-RTPS)]
  dds -. optional: connext feature .-> rti[(RTI Connext DDS)]
```

Rust 1.80+ (edition 2021), `axum` HTTP/SSE + Leptos SSR web UI, `dust_dds` 0.13 for the default DDS backend, and `serde` / `serde_json` for message and scenario formats. Design: [`docs/02-design.md`](docs/02-design.md) · Parity checklist: [`docs/01-legacy-analysis.md`](docs/01-legacy-analysis.md) (both Korean)

## Quick start (Rust)

The default build uses `dust_dds` for DDS and needs no commercial SDK, no `NDDSHOME` and no license file.

```sh
cargo test --workspace
cargo test -p sf-udp -- --ignored   # multicast; depends on the network setup
cargo build --release --workspace   # target/release/horai and sf-web
```

`horai status` shows the DDS backend of the running server: `rtps` is `dust_dds`, `connext` is RTI Connext.

### First walkthrough (browser)

```sh
cargo run -p sf-web        # http://127.0.0.1:3210, prints where the token file is
```

1. Open `http://127.0.0.1:3210` in a browser and choose **Samples** → a loopback sample (for example *배달 로봇 제어* / *Delivering robot control*, which loads `robot_topics.xml` and `robot_qos.xml`), or load your own XML documents on the DDS tab.
2. Pick a topic and direction, then publish or subscribe — or open **Scenario**, load a protocol's sample steps and press **Run** to see pass/fail per step.
3. Filter or pause the log, open a frame in the inspector, and export the recorded traffic as CSV/JSON.
4. For hands-on guidance, open **Guide** for the per-protocol tutorial.

#### Optional: RTI Connext DDS

The `connext` feature replaces `dust_dds` with RTI Connext DDS. It needs your own RTI Connext DDS installation and a C compiler (MSVC on Windows). Set the paths for the current shell only:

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
| `HORAI_ADDR` | Address and port, `127.0.0.1:3210` by default; other than loopback only with `HORAI_ALLOW_REMOTE=1` |
| `HORAI_ALLOW_REMOTE=1` | Lets other computers in (also `HORAI_ENV=docker\|kubernetes`); then listens on `0.0.0.0:3210` by default |
| `HORAI_ALLOWED_HOSTS` | `Host` names to accept, separated by commas; with remote access any by default |
| `HORAI_API_TOKEN` | Sets the token. Otherwise the file `api-token` is created in the data directory |
| `HORAI_NO_AUTH=1` | Turns the token check off, on loopback only. Host and Origin are still checked. A server that others can reach refuses to start with it |
| `HORAI_DATA_DIR` | Where the token, the scenarios and the environment profile are kept |

**Who gets in.** On loopback the browser UI works without a token, and every other program needs it. As soon as others can reach the server (another address, or extra allowed hosts), browser headers prove nothing, so *every* request to `/api/v1` needs the token. The UI then asks for it once and exchanges it at `POST /api/v1/login` for an `HttpOnly` cookie that lasts until the server restarts. In a container the token is in `/data/api-token` (`docker compose exec horai-bridge cat /data/api-token`), or set `HORAI_API_TOKEN`. The server speaks plain HTTP; put TLS in front of it in networks you do not trust.

**Environment.** `PATCH /environment` changes only the given fields, all or none; `null` or `clear_fields` resets optional ones, and unknown names are refused. `POST /environment/reset` goes back to the detected defaults or to a `preset`. Fields locked by `HORAI_*` variables keep their value and are listed in `ignored_locked_fields`. `PUT` still replaces the whole profile. DDS sessions take the network settings they do not mention from this profile, and a saved `dds_discovery: local_only` applies to sessions that say nothing about `local_only` or `network`.

### Command line (`horai`)

`horai` starts the server and controls a running one. Every command is one call to `/api/v1`, so sessions opened here also show up in the browser.

```sh
cargo install --path crates/horai-cli   # or: cargo run -p horai-cli -- <command>
horai serve                             # browser UI and API on http://127.0.0.1:3210

ID=$(horai session create --transport udp --bind 127.0.0.1:0 --target 127.0.0.1:9001)
horai send $ID --text PING              # or --hex "02 03", --json '{"id":7}', --blocks '[...]'
horai frames $ID --filter 'rx && payload contains "PONG"' --wait-ms 2000
horai watch $ID --filter rx             # prints messages as they come, until Ctrl+C
horai watch $ID --count 5 --timeout-ms 10000 --reconnect
horai frames $ID --all                  # everything in the log instead of one page
horai send $ID --text PING --repeat 10 --interval-ms 200
horai dissect $ID 1
horai scenario run $ID test.json        # a file or a saved name; exit code 1 unless it passes
horai scenario run $ID test.json --no-wait     # then: scenario run-get RUN --wait-ms 5000
horai scenario run-control RUN stop     # or pause, resume
horai scenario runs                     # running and past runs
horai record start $ID                  # ... traffic ...; --mode append continues the last one
horai record stop $ID --save smoke
horai export $ID --format csv --bom -o log.csv   # --bom for Excel
horai session close $ID
```

Other sessions:

```sh
horai session create --transport tcp --role server --bind 0.0.0.0:9000        # accepts clients
horai session create --transport udp --bind 127.0.0.1:0 --target 127.255.255.255:9001 --broadcast
horai session create --transport udp --bind 0.0.0.0:5000 --target 239.1.2.3:5000 --multicast 239.1.2.3
horai dds documents docs/samples/robot_topics.xml docs/samples/robot_qos.xml
horai sample list
horai sample start dds-robot
horai sample stop dds-robot
horai session create --transport dds --xml-file app.xml --qos Lib::Reliable \
  --participant Lib::Node --writer Pub::W --reader ""
horai session create --transport dds --document topics.xml --document qos.xml \
  --topic RobotOrder=both,pub-qos=Lib::Reliable,sub-qos=Lib::BestEffort \
  --interface eth1 --unicast-peers 10.0.0.5:7400      # the rest comes from `horai env get`
horai session topics $ID                # types and QoS in use
horai env set --interface eth1 --mtu 1450 && horai env set --clear mtu && horai env reset
horai serve --allow-remote --allowed-host horai.example:3210 --data-dir /srv/horai
```

`--topic` is `NAME[=publish|subscribe|both][,type=T][,qos=P][,pub-qos=P][,sub-qos=P]`; an empty profile means the DDS default. `--interface` takes the name or the IPv4 address of an adapter, for UDP and DDS.

What a TCP server sends goes to all clients, or to one of the `peers` in `session get` with `--to`. If the XML has several participants, `--writer` and `--reader` are looked up only in the one given with `--participant`, and an unknown name is refused with a list of the existing ones. `--qos` replaces the QoS of the writer and the reader with a profile of the XML. `--xml-file` also takes an `.idl` file, `--xml` any schema file on the server.

There are also `status`, `health`, `firewall`, `interfaces`, `session list|get`, `filter`, `packet build|checksum`, `dds schema` (with `--participant` and `--writer`), `record get`, `scenario list|get|save|delete` and `stats`; see `horai <command> --help`, which has examples for `--blocks` and scenario files.

- `--url` (`HORAI_URL`) picks the server. `--token` (`HORAI_API_TOKEN`) is only needed when the server does not run as the same user on this machine; otherwise the saved token is used.
- `--json` prints the server's answer as JSON. With `send` put it first, `horai --json send ...`, because there `--json` is the payload.
- `--output-format text|json|ndjson` works for every command, also for `send`. `ndjson` prints the items of a list on a line each. `--json` is the same as `json`.
- `--http-timeout-ms` (`HORAI_HTTP_TIMEOUT_MS`) is how long to wait for an answer to begin, 60 seconds by default.
- Closing a session that is not there succeeds with `already_closed`, so it can be repeated.
- Exit codes: 0 success, 1 other failure (including a failed or stopped scenario), 2 wrong usage, 3 server not reachable, 4 token or host refused, 5 not found, 6 timeout, 7 not possible in the current state (such as a closed session or a refused message). Before, 3 to 7 were 1. Errors and warnings go to stderr.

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

Besides the tools there are:

- **Structured results**: every tool has annotations (read-only, destructive, ...) and an `outputSchema`, and returns `structuredContent` next to the text. Lists and texts are under `result`.
- **Resources**: `horai://capabilities` (versions and functions of both sides, also readable while the server is down), `status`, `sessions`, `environment`, `interfaces`, `samples`, `scenarios`, `runs`, and `horai://sessions/{id}` with `/frames`, `/stats` and `/topics`, `horai://scenarios/{name}`, `horai://runs/{id}`.
- **Prompts**: `inspect-session`, `exercise-connection`, `diagnose-dds`.
- **Progress and cancellation**: waiting calls (`send` with `repeat`, `get_frames` with `wait_ms`, `run_scenario`, `get_run`) report progress when the client sends a `progressToken`. `notifications/cancelled` ends them without an answer, and stops the run that a cancelled `run_scenario` started.

Use the full path of the executable if `horai` is not on the `PATH`. For another server address add `"env": { "HORAI_URL": "..." }` (OpenCode: `environment`).

## Compatibility and verification

| Item | Status |
|---|---|
| Rust toolchain | 1.80+ (edition 2021), default feature set builds without any DDS SDK |
| CI (`.github/workflows/ci.yml`) | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` on Ubuntu and Windows; tracked XML inputs are parsed |
| TCP / UDP | Client/server and unicast/broadcast/multicast tested over loopback; `--ignored` multicast tests depend on the network setup |
| DDS / RTPS | `dust_dds` 0.13 over UDPv4; publish/subscribe round trip between two `horai` processes verified on Windows. Other DDS vendors are **not** tested; some QoS policies and `@key` definitions are reported as unsupported by `dust_dds` |
| Optional `connext` | Requires a locally installed RTI Connext DDS and a C compiler; not exercised by public CI |
| MAK RTI (HLA) | Design only; deferred until a MAK RTI installation is available |
| Legacy .NET UI | Kept on the [`archive/old-ui`](https://github.com/saturnone1/HORAI/tree/archive/old-ui) branch; not built by the Rust workspace |

## License

No license file is present in this repository, so all rights are reserved by the owner by default. `dust_dds`, RTI Connext DDS and other packages keep their own licenses; license files, private keys and real user data are not part of the source bundle.

## Contributing

Issues and pull requests are welcome. Before opening a PR, run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` (the same checks as CI), keep both `README.md` and `README.ko.md` in sync for user-facing changes, and avoid committing credentials, private keys, real user data or SDK license files.
