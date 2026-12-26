# Signal Forge DDS

[한국어](README.ko.md) · **English**

> **Legacy, frozen.** This is the .NET/Blazor implementation; the Rust rewrite lives at the [repository root](../README.md). Run the commands below from `legacy/`.

> A web-based DDS workbench built on [DDSClient](https://github.com/saturnone1/DDSClient): pick message modules, configure topics and QoS, and publish/subscribe from the browser.

![.NET](https://img.shields.io/badge/.NET-9-512BD4)
![Blazor](https://img.shields.io/badge/UI-Blazor%20%2B%20MudBlazor-5C2D91)
![RTI Connext DDS](https://img.shields.io/badge/RTI%20Connext%20DDS-7.3.1-0F6CBD)
![Deploy](https://img.shields.io/badge/deploy-Docker%20Compose%20%7C%20Kubernetes-2496ED)

## Features

- **Message modules** — choose among built C# modules; drop a module DLL plus its exact contract XML into `modules/` and restart, no Signal Forge rebuild. Mismatched DLL/XML or duplicate module names fail startup.
- **Topics and QoS** — select name, message type, publish/subscribe direction and QoS profile in the UI; edit the external `qos_profiles.xml` without rebuilding. Existing sessions keep their original settings; saved changes apply to new sessions.
- **Profiles** — import/export `connection.json`; versioned profile storage (`data/dds-profiles.json` plus per-version connection, QoS and contract snapshots) with revision-based conflict detection across browsers.
- **Honest latency** — latency is shown only when RTI provides the source timestamp; the UI history keeps the last 50 events per session while counters track all received events.
- **Air-gapped deployment** — Docker Compose (`deploy/compose.yaml`) and a Kubernetes bundle with an offline install script (`k8s/`).

## Architecture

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

## Quick start

The source build expects the [DDSClient](https://github.com/saturnone1/DDSClient) checkout next to this repository (`../../DDSClient` from `legacy/`) with its generated C# modules built (module list from `DDS_Nuget/generated/BuiltModules.props`).

The commercial RTI NuGet packages are not in the repository. Before the first build, including Docker builds, copy them from your own RTI Connext DDS 7.3.1 installation (`$NDDSHOME/lib/dotnet` on Linux). Git ignores them; restore fails without them.

```powershell
Copy-Item "C:\Program Files\rti_connext_dds-7.3.1\lib\dotnet\Rti.ConnextDds*.nupkg" rti\nupkg\
```

```powershell
dotnet build .\ASAP.csproj --configuration Release
dotnet run --project .\ASAP.csproj
docker build -f Dockerfile -t signal-forge:ddsclient ../..
```

The Docker build expects this repository to be checked out in a directory named `Signal-Forge`.

Override with `DDSClientRoot` (DDSClient location) and `DdsModuleSelectionFile` (module list); `SIGNAL_FORGE_MODULE_DIRECTORY` adds or replaces modules at runtime (external DLLs win on name clash) and `DdsProfiles__StoragePath` moves profile storage. Provide the RTI license separately via `RTI_LICENSE_FILE`. Kubernetes air-gap install: [`k8s/README.ko.md`](k8s/README.ko.md) (Korean).

Integration tests need a valid RTI license and Docker:

```powershell
./eng/test-dds-integration.ps1 -Docker -RuntimeStress
```

## Requirements

- .NET 9 SDK, DDSClient sibling checkout, RTI Connext DDS 7.3.1 license
- Docker (container build/tests); Linux Kubernetes node with `kubectl` for the k8s bundle (TCP 5226 free)
- Modules contain executable code: only place trusted build outputs; hot reload of DLLs is not supported

## License

No license file is present in this repository, so all rights are reserved by the owner by default. RTI Connext DDS, MudBlazor and other packages keep their own licenses; license files, private keys and real user data are not part of the source bundle.
