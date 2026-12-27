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
