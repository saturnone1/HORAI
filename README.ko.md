# HORAI

**한국어** · [English](README.md)

> **HORAI**(호라이, 구 *Signal Forge*) — 계절의 규칙적 변화와 시간의 흐름, 질서를 맡은 그리스 신화의 여신들(에우노미아·디케·에이레네)에서 이름을 딴 통신 테스트 워크벤치입니다. TCP, UDP, DDS 및 향후 MAK RTI(HLA) 메시지를 발행·구독·분석·자동화할 수 있습니다. DDS는 오픈소스 순수 Rust 구현인 [`dust_dds`](https://crates.io/crates/dust_dds)(DDSI-RTPS)로 동작하므로 상용 SDK가 필요 없으며, RTI Connext DDS는 선택 빌드 기능입니다.
>
> 이전 .NET 앱은 [`archive/old-ui`](https://github.com/saturnone1/HORAI/tree/archive/old-ui) 브랜치에 보관되어 있습니다.

![Rust](https://img.shields.io/badge/Rust-rewrite%20in%20progress-B7410E)
![DDS](https://img.shields.io/badge/DDS-dust__dds%200.13%20%28DDSI--RTPS%29-0F6CBD)

## 현재 상태

| 구성 | 상태 |
|---|---|
| `crates/sf-core` | 전송 trait, 기능 표시(capabilities), 메시지 봉투, 프레이밍·코덱 |
| `crates/sf-tcp` | 클라이언트·서버, 루프백 테스트 |
| `crates/sf-udp` | 유니캐스트·브로드캐스트·멀티캐스트, 루프백 테스트 |
| `crates/sf-dds` | 오픈소스 순수 Rust 구현 `dust_dds`로 UDPv4 위에서 DDSI-RTPS 통신. SDK나 네이티브 라이브러리 불필요. QoS 문서와 토픽·타입 XML 문서를 함께 읽어(타입은 OMG IDL·ROS `.msg` 지원) 코드 생성 없이 동작하며, 참가자·Writer 정의가 없는 문서도 자동으로 엔티티를 준비하고 적용 QoS·매칭 수·QoS 불일치를 보고. Windows에서 `horai` 프로세스 두 개 사이의 발행/구독 왕복 확인, 다른 DDS 제품과는 시험하지 않음. 선택 사항인 `connext` feature를 켜면 RTI Connext C API를 대신 사용 |
| MAK RTI(HLA) | 설치본을 확보할 때까지 보류, 설계만 있음 |
| 웹 UI (`crates/sf-web`) | `cargo run -p sf-web` — 한국어/영어 전환을 지원하는 워크벤치. DDS 전용 화면(QoS·토픽 문서 즉시 읽기, 적용 QoS 확인, 중첩 구조체·열거형·시퀀스 발행 폼, 발행 시각·Writer GUID·인스턴스 상태·매칭 수·QoS 불일치 표시, 바이트 도구 제외), TCP 클라이언트/서버·프레이밍, UDP 유니캐스트/브로드캐스트/멀티캐스트·MTU 및 실제 네트워크 전송 확인, 프로토콜별 원클릭 루프백 샘플, 프로토콜별 인터랙티브 튜토리얼 지원 |
| CLI·MCP 서버 (`crates/horai-cli`) | `horai` — 서버 시작, 명령줄, AI 에이전트용 MCP 서버. 모두 `/api/v1` 위에서 동작 |

```mermaid
flowchart LR
  browser[브라우저] --> api
  cli[horai CLI / MCP] --> api
  api[sf-web<br/>/api/v1] --> app[sf-app]
  app --> tcp[sf-tcp]
  app --> udp[sf-udp]
  app --> dds[sf-dds]
  dds --> dust[(dust_dds<br/>DDSI-RTPS)]
  dds -. 선택: connext feature .-> rti[(RTI Connext DDS)]
```

설계: [`docs/02-design.md`](docs/02-design.md) · 동등성 체크리스트: [`docs/01-legacy-analysis.md`](docs/01-legacy-analysis.md)

## 빠른 시작 (Rust)

기본 빌드는 DDS에 `dust_dds`를 쓰며 상용 SDK, `NDDSHOME`, 라이선스 파일이 필요 없습니다.

```sh
cargo test --workspace
cargo test -p sf-udp -- --ignored   # 멀티캐스트, 네트워크 환경에 따라 다름
cargo build --release --workspace   # target/release/horai, sf-web
```

`horai status`는 실행 중인 서버의 DDS 백엔드를 보여 줍니다. `rtps`는 `dust_dds`, `connext`는 RTI Connext입니다.

#### 선택: RTI Connext DDS

`connext` feature는 `dust_dds` 대신 RTI Connext DDS를 사용합니다. 직접 설치한 RTI Connext DDS와 C 컴파일러(Windows는 MSVC)가 필요하며, 경로는 현재 셸에만 지정합니다.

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
| `GET /interfaces` | 네트워크 어댑터 목록(IPv4 브로드캐스트 주소 포함) |
| `GET /firewall` | Windows 방화벽 TCP/UDP 인바운드 허용 여부 조회(읽기 전용) |
| `GET /samples`, `POST /samples/{id}/start`, `POST /samples/{id}/stop` | 프로토콜별 원클릭 루프백 샘플 목록·시작·중지 |
| `GET·POST /sessions`, `GET·DELETE /sessions/{id}` | 세션. `DELETE ?keep_log=true`는 로그를 남깁니다 |
| `GET /sessions/{id}/topics` | 토픽 기반 DDS 세션의 토픽·타입·적용 QoS 조회 |
| `POST /sessions/{id}/send` | `text`·`json`·`hex`·`blocks` 중 하나, 선택: `checksum`, `to`, `req_id` |
| `GET /sessions/{id}/frames?after=&filter=&limit=`, `…/frames/{seq}/dissection` | 프레임과 디섹션 |
| `GET /sessions/{id}/events?after=&filter=` | SSE. `Last-Event-ID`로 이어받습니다 |
| `GET /sessions/{id}/stats`, `…/export?format=csv\|json` | 통계, 내보내기 |
| `POST /packets/build`, `/packets/checksum`, `GET /filters/check?filter=` | 조립, 체크섬, 필터 검사 |
| `POST /dds/documents` | QoS 문서와 토픽·타입 문서를 함께 읽어 도메인·참가자·토픽·QoS 프로필·문제 위치 반환 |
| `GET /dds/schema?file=`(선택: `participant`, `writer`), `POST /dds/schema` | 서버의 XML 파일 또는 본문의 XML |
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
horai session create --transport udp --bind 127.0.0.1:0 --target 127.255.255.255:9001 --broadcast
horai session create --transport udp --bind 0.0.0.0:5000 --target 239.1.2.3:5000 --multicast 239.1.2.3
horai dds documents docs/samples/robot_topics.xml docs/samples/robot_qos.xml
horai sample list
horai sample start dds-robot
horai sample stop dds-robot
horai session create --transport dds --xml-file app.xml --qos Lib::Reliable \
  --participant Lib::Node --writer Pub::W --reader ""
```

TCP 서버가 보내는 메시지는 모든 클라이언트에 가며, `--to`에 `session get`의 `peers` 중 하나를 적으면 그 클라이언트에만 갑니다. XML에 참가자가 여러 개면 `--writer`와 `--reader`는 `--participant`로 고른 참가자 안에서만 찾고, 없는 이름이면 있는 이름을 나열하며 거부합니다. `--qos`는 라이터와 리더의 QoS를 XML에 있는 프로파일로 바꿉니다. `--xml-file`에는 `.idl` 파일도, `--xml`에는 서버에 있는 모든 스키마 파일을 쓸 수 있습니다.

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

## 라이선스

저장소에 라이선스 파일이 없어 기본적으로 모든 권리가 소유자에게 있습니다. `dust_dds`, RTI Connext DDS 등 패키지는 각자의 라이선스를 따르며, 라이선스 파일·개인 키·실제 사용자 데이터는 소스 번들에 포함하지 않습니다.
