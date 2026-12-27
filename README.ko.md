# HORAI

**한국어** · [English](README.md)

> **HORAI**(호라이, 구 *Signal Forge*) — 계절의 규칙적 변화와 시간의 흐름, 질서를 맡은 그리스 신화의 여신들(에우노미아·디케·에이레네)에서 이름을 딴 통신 테스트 워크벤치입니다. TCP, UDP, RTI Connext DDS 및 향후 MAK RTI(HLA) 메시지를 발행·구독·분석·자동화할 수 있으며, 기존 .NET 버전은 [`legacy/`](legacy/README.ko.md)에 유지되어 있습니다.

![Rust](https://img.shields.io/badge/Rust-rewrite%20in%20progress-B7410E)
![RTI Connext DDS](https://img.shields.io/badge/RTI%20Connext%20DDS-7.3.1-0F6CBD)
![Legacy](https://img.shields.io/badge/legacy-.NET%209%20%2B%20Blazor-512BD4)

## 현재 상태

| 구성 | 상태 |
|---|---|
| `crates/sf-core` | 전송 trait, 기능 표시(capabilities), 메시지 봉투, 프레이밍·코덱 |
| `crates/sf-tcp` | 클라이언트·서버, 루프백 테스트 |
| `crates/sf-udp` | 유니캐스트·멀티캐스트, 루프백 테스트 |
| `crates/sf-dds` | DDSClient 없이 Connext C API를 직접 사용. 타입·토픽·QoS는 XML로 정의하며 코드 생성이 없음. Windows에서 발행/구독 왕복 1건 확인. `connext` feature 필요 |
| MAK RTI(HLA) | 설치본을 확보할 때까지 보류, 설계만 있음 |
| 웹 UI (`crates/sf-web`) | `cargo run -p sf-web` — NIC 어댑터 선택, TCP 프레이밍·UDP MTU·DDS XML 필드 폼, ComAnalyzer HEX↔ASCII·패킷 빌더·체크섬, Wireshark 3-Pane 디섹터·디스플레이 필터, 시나리오 빌더·실행기·레코더 및 인터랙티브 튜토리얼 투어 지원 |
| CLI·MCP 서버 (`crates/horai-cli`) | `horai` — 서버 시작, 명령줄, AI 에이전트용 MCP 서버. 모두 `/api/v1` 위에서 동작 |

설계: [`docs/02-design.md`](docs/02-design.md) · 동등성 체크리스트: [`docs/01-legacy-analysis.md`](docs/01-legacy-analysis.md)

## 빠른 시작 (Rust)

기본 빌드에는 상용 SDK가 필요 없습니다.

```sh
cargo test --workspace
cargo test -p sf-udp -- --ignored   # 멀티캐스트, 네트워크 환경에 따라 다름
```

RTI Connext DDS와 C 컴파일러(Windows는 MSVC)가 설치되어 있으면 현재 셸에만 경로를 지정해 실행합니다.

```powershell
$env:NDDSHOME = 'C:\path\to\rti_connext_dds-7.3.1'
$env:PATH = "$env:NDDSHOME\lib\x64Win64VS2017;$env:PATH"
cargo test -p sf-dds --features connext
```

### HTTP API (`/api/v1`)

브라우저 화면이 쓰는 기능은 모두 HTTP로도 쓸 수 있습니다. 같은 세션을 화면과 스크립트·AI 에이전트가 함께 보고 조작합니다.

```sh
cargo run -p sf-web        # http://127.0.0.1:3210, 토큰 파일의 위치를 출력합니다
AUTH="Authorization: Bearer $(cat <토큰 파일>)"; API=http://127.0.0.1:3210/api/v1
curl -H "$AUTH" $API/sessions -d '{"transport":"udp","bind":"127.0.0.1:0","target":"127.0.0.1:9001"}'
curl -H "$AUTH" $API/sessions/<id>/send -d '{"req_id":"a1","text":"PING"}'
curl -H "$AUTH" -N "$API/sessions/<id>/events?filter=rx"
```

| 경로 | 기능 |
|---|---|
| `GET /status` | 버전, DDS 백엔드, 지원 기능, 활성 세션 수 |
| `GET /interfaces` | 네트워크 어댑터 |
| `GET·POST /sessions`, `GET·DELETE /sessions/{id}` | 세션. `DELETE ?keep_log=true`는 로그를 남깁니다 |
| `POST /sessions/{id}/send` | `text`·`json`·`hex`·`blocks` 중 하나, 선택: `checksum`, `to`, `req_id` |
| `GET /sessions/{id}/frames?after=&filter=&limit=`, `…/frames/{seq}/dissection` | 프레임과 디섹션 |
| `GET /sessions/{id}/events?after=&filter=` | SSE. `Last-Event-ID`로 이어받습니다 |
| `GET /sessions/{id}/stats`, `…/export?format=csv\|json` | 통계, 내보내기 |
| `POST /packets/build`, `/packets/checksum`, `GET /filters/check?filter=` | 조립, 체크섬, 필터 검사 |
| `GET /dds/schema?file=`, `POST /dds/schema` | 서버의 XML 파일 또는 본문의 XML |
| `GET·POST /scenarios`, `GET·DELETE /scenarios/{name}` | 저장된 시나리오 |
| `POST /sessions/{id}/scenarios/run`, `GET /runs?session=`, `GET /runs/{id}?wait_ms=`, `POST /runs/{id}/stop\|pause\|resume` | 시나리오 실행과 이력(최근 100개, 서버 재시작 전까지) |
| `GET /sessions/{id}/record`, `POST …/record/start?mode=new\|append`, `…/record/stop` | 녹화 |

오류는 항상 `{"code","message","field","retryable"}`이며 일부에는 `details`가 붙습니다.

| 환경 변수 | 뜻 |
|---|---|
| `HORAI_ADDR` | 주소와 포트. 기본 `127.0.0.1:3210`, 루프백만 가능 |
| `HORAI_API_TOKEN` | 토큰을 직접 지정. 없으면 데이터 폴더의 `api-token` 파일을 만들어 씁니다 |
| `HORAI_NO_AUTH=1` | 토큰 검사를 끕니다. Host·Origin 검사는 유지됩니다 |
| `HORAI_DATA_DIR` | 토큰과 시나리오를 두는 폴더 |

### 명령줄 (`horai`)

`horai`는 서버를 시작하고, 실행 중인 서버를 조작합니다. 명령 하나가 `/api/v1` 호출 하나이므로 여기서 연 세션은 브라우저에도 보입니다.

```sh
cargo install --path crates/horai-cli   # 또는: cargo run -p horai-cli -- <명령>
horai serve                             # http://127.0.0.1:3210 에서 화면과 API

ID=$(horai session create --transport udp --bind 127.0.0.1:0 --target 127.0.0.1:9001)
horai send $ID --text PING              # 또는 --hex "02 03", --json '{"id":7}', --blocks '[...]'
horai frames $ID --filter 'rx && payload contains "PONG"' --wait-ms 2000
horai watch $ID --filter rx             # 메시지를 실시간으로 출력, Ctrl+C로 종료
horai send $ID --text PING --repeat 10 --interval-ms 200
horai dissect $ID 1
horai scenario run $ID test.json        # 파일 또는 저장된 이름. 통과하지 못하면 종료 코드 1
horai scenario runs                     # 진행 중이거나 끝난 실행 이력
horai record start $ID                  # ... 통신 ...; --mode append는 이전 녹화에 이어서
horai record stop $ID --save smoke
horai export $ID --format csv -o log.csv
horai session close $ID
```

다른 형태의 세션:

```sh
horai session create --transport tcp --role server --bind 0.0.0.0:9000        # 클라이언트를 받는 서버
horai session create --transport udp --bind 0.0.0.0:5000 --target 239.1.2.3:5000 --multicast 239.1.2.3
horai session create --transport dds --xml-file app.xml --qos Lib::Reliable \
  --participant Lib::Node --writer Pub::W --reader ""
```

TCP 서버가 보내는 메시지는 모든 클라이언트에 가며, `--to`에 `session get`의 `peers` 중 하나를 적으면 그 클라이언트에만 갑니다. `--qos`는 라이터와 리더의 QoS를 XML에 있는 프로파일로 바꿉니다. `--xml-file`에는 `.idl` 파일도, `--xml`에는 서버에 있는 모든 스키마 파일을 쓸 수 있습니다.

이 밖에 `status`, `interfaces`, `session list|get`, `filter`, `packet build|checksum`, `dds schema`, `scenario list|get|save|delete`, `stats`가 있습니다. `horai <명령> --help`를 참고하세요. `--blocks`와 시나리오 파일 예시도 들어 있습니다.

- `--url`(`HORAI_URL`)로 서버를 고릅니다. `--token`(`HORAI_API_TOKEN`)은 서버가 이 PC의 같은 사용자로 실행 중이 아닐 때만 필요하며, 그 외에는 저장된 토큰을 씁니다.
- `--json`은 서버의 응답을 JSON으로 출력합니다. `send`에서는 `--json`이 보낼 내용이므로 `horai --json send ...`처럼 앞에 붙입니다.
- 종료 코드: 0 성공, 1 실패(시나리오 실패 포함), 2 잘못된 사용법. 오류는 stderr로 나옵니다.

### MCP 서버 (`horai mcp`)

`horai mcp`는 같은 기능을 표준 입출력 MCP 도구로 AI 에이전트에 제공합니다. 이것도 클라이언트이므로 `horai serve`를 먼저 실행해 두어야 합니다.

```sh
claude mcp add horai -- horai mcp       # Claude Code
codex mcp add horai -- horai mcp        # Codex
```

Antigravity, Claude Desktop처럼 `mcpServers` 설정 파일을 쓰는 경우:

```json
{ "mcpServers": { "horai": { "command": "horai", "args": ["mcp"] } } }
```

OpenCode(`opencode.json`):

```json
{ "mcp": { "horai": { "type": "local", "command": ["horai", "mcp"], "enabled": true } } }
```

`horai`가 `PATH`에 없으면 실행 파일의 전체 경로를 적습니다. 다른 주소의 서버를 쓰려면 `"env": { "HORAI_URL": "..." }`를 추가합니다(OpenCode는 `environment`).

## 레거시 앱 (.NET)

Docker, Kubernetes, 통합 검사를 포함한 전체 안내는 [`legacy/README.ko.md`](legacy/README.ko.md)에 있습니다.

- **메시지 모듈** — 빌드된 C# 모듈을 선택하며, 모듈 DLL과 정확히 대응하는 계약 XML을 `modules/`에 넣고 재시작하면 Signal Forge 재빌드 없이 추가·교체됩니다. DLL/XML 불일치나 모듈 이름 중복은 시작 실패로 처리됩니다.
- **토픽·QoS** — UI에서 이름, 메시지 타입, 발행/구독 방향, QoS 프로파일을 선택하고 외부 `qos_profiles.xml`을 재빌드 없이 수정합니다. 기존 세션은 생성 당시 설정을 유지하고 저장한 변경은 새 세션에 적용됩니다.
- **프로필** — `connection.json` 가져오기·내보내기, 버전별 프로필 저장(`data/dds-profiles.json`과 버전별 연결·QoS·계약 스냅샷), 여러 브라우저 동시 편집은 리비전으로 충돌을 감지합니다.
- **정직한 지연 표시** — RTI가 원본 발행 시각을 제공할 때만 지연을 표시하며, UI 이력은 세션당 최근 50건이지만 누적 개수는 모든 수신 이벤트를 반영합니다.
- **폐쇄망 배포** — Docker Compose(`legacy/deploy/compose.yaml`)와 오프라인 설치 스크립트가 있는 Kubernetes 번들(`legacy/k8s/`).

```mermaid
flowchart LR
  browser[브라우저] --> ui[Blazor + MudBlazor UI]
  ui --> svc[세션 / 프로필 서비스]
  svc --> core[DDSClient Core]
  mods[modules/<br/>DLL + 계약 XML] --> core
  qos[qos_profiles.xml] --> core
  core --> rti[(RTI Connext DDS 7.3.1)]
  svc --> store[(data/ 프로필)]
```

.NET 9 SDK, 이 저장소와 나란히 놓인 [DDSClient](https://github.com/saturnone1/DDSClient) 저장소와 빌드된 모듈, RTI Connext DDS 7.3.1이 필요합니다. RTI NuGet 패키지는 저장소에 없으므로 설치본에서 먼저 복사하십시오.

```powershell
cd legacy
Copy-Item "C:\Program Files\rti_connext_dds-7.3.1\lib\dotnet\Rti.ConnextDds*.nupkg" rti\nupkg\
dotnet build .\ASAP.csproj --configuration Release
dotnet run --project .\ASAP.csproj
```

## 라이선스

저장소에 라이선스 파일이 없어 기본적으로 모든 권리가 소유자에게 있습니다. RTI Connext DDS, MudBlazor 등 패키지는 각자의 라이선스를 따르며, 라이선스 파일·개인 키·실제 사용자 데이터는 소스 번들에 포함하지 않습니다.
