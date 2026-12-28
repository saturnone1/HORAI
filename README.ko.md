# HORAI

**한국어** · [English](README.md)

> **HORAI**(호라이, 구 *Signal Forge*) — 계절의 규칙적 변화와 시간의 흐름, 질서를 맡은 그리스 신화의 여신들(에우노미아·디케·에이레네)에서 이름을 딴 **웹 기반 DDS/RTPS·TCP·UDP 통신 테스트 워크벤치**입니다. 브라우저에서 메시지를 발행·구독하고, 단계별 시나리오를 실행하며, 통신 기록과 패킷을 검사할 수 있습니다. CLI와 AI 에이전트용 MCP 서버도 같은 백엔드를 사용합니다.
>
> DDS는 오픈소스 순수 Rust 구현인 [`dust_dds`](https://crates.io/crates/dust_dds)(DDSI-RTPS)로 동작하므로 상용 SDK가 필요 없으며, RTI Connext DDS는 선택 빌드 기능입니다. 이전 .NET 앱은 [`archive/old-ui`](https://github.com/saturnone1/HORAI/tree/archive/old-ui) 브랜치에 보관되어 있습니다.

![Rust](https://img.shields.io/badge/Rust-rewrite%20in%20progress-B7410E)
![DDS](https://img.shields.io/badge/DDS-dust__dds%200.13%20%28DDSI--RTPS%29-0F6CBD)

[![HORAI 메인 워크벤치 — 실행 중인 DDS/RTPS 샘플과 시나리오](docs/screens/10-main-dds-workbench.png)](docs/screens/10-main-dds-workbench.png)
<sub>메인 화면: 도메인 20의 `dds-robot/robot` 샘플(`RobotState` 발행 · `RobotOrder` 구독), 6단계 시나리오 통과 결과, 발행 시각·Writer GUID·인스턴스 상태를 포함한 중첩 샘플 상세.</sub>

## 한눈에 보기

- **하나의 브라우저 워크벤치에서 세 가지 프로토콜** — DDS/RTPS 발행·구독, TCP 클라이언트/서버·프레이밍, UDP 유니캐스트/브로드캐스트/멀티캐스트·MTU 확인
- **코드 생성·상용 SDK 없는 DDS** — QoS 및 토픽·타입 XML 문서(타입은 OMG IDL·ROS `.msg`도 지원)를 읽어 적용 QoS를 미리 보고, 스키마 기반 폼으로 발행하며 매칭 수·QoS 불일치를 확인
- **프로토콜별 단계 시나리오** — 송신/기대/대기/반복(DDS는 샘플 발행/대기/샘플 수신 대기), 저장·가져오기/내보내기, 실행·일시정지·재개 및 단계별 통과/실패 표시
- **기록·필터·검사** — 실시간 메시지 로그, 표현식 필터, CSV/JSON 내보내기, 패킷 디섹션(IPV4/UDP 헤더·HEX 페이로드) 및 연결 오류 진단
- **바로 시도 가능** — 프로토콜별 원클릭 루프백 샘플과 인터랙티브 가이드, 한국어/영어 UI 전환
- **자동화 친화적** — 브라우저 UI, `horai` CLI, AI 에이전트용 MCP가 모두 동일한 `/api/v1`을 사용

## 화면 캡처

| **DDS / RTPS — 문서, 토픽, 시나리오** | **TCP — 클라이언트/서버와 시나리오** |
| :---: | :---: |
| [![HORAI DDS 구성 화면](docs/screens/11-dds-setup-scenario.png)](docs/screens/11-dds-setup-scenario.png) | [![HORAI TCP 시나리오](docs/screens/12-tcp-scenario.png)](docs/screens/12-tcp-scenario.png) |
| <sub>`robot_topics.xml`·`robot_qos.xml`을 읽어 `RobotState`/`RobotOrder`를 발행+구독으로 선택하고 저장된 DDS 단계 시나리오를 표시합니다(이 캡처에서는 아직 미연결 상태).</sub> | <sub>TCP 클라이언트 모드의 저장된 루프백 시나리오: TEXT/JSON 송신, 응답 기대, 지연 단계(실행 전 대기 상태).</sub> |

| **UDP — 데이터그램 시나리오와 패킷 인스펙터** |
| :---: |
| [![HORAI UDP 인스펙터](docs/screens/13-udp-inspector.png)](docs/screens/13-udp-inspector.png) |
| <sub>UDP 시나리오 실행에서 `hello all`을 송신했으나 기대한 응답이 시간 초과됨(`1 passed / 1 failed`). 연결 오류 진단과 재구성된 IPv4/UDP 프레임·HEX 페이로드를 인스펙터에서 확인할 수 있습니다.</sub> |

## 특징

- **로컬 우선**: 기본 빌드는 상용 DDS SDK, `NDDSHOME`, 라이선스 파일이 필요 없고 웹 서버는 루프백(`127.0.0.1:3210`)에만 바인딩합니다. 이전 .NET 배포 맥락에는 에어갭 Kubernetes와 오프라인 NuGet이 포함되었습니다([`docs/01-legacy-analysis.md`](docs/01-legacy-analysis.md) 참고).
- **한국어 UI + 영어 전환**: 화면 문자열은 `ko.json` / `en.json`으로 관리하며 상단에서 전환합니다.
- **사람과 에이전트가 쓰는 하나의 백엔드**: 브라우저·CLI·MCP가 같은 `/api/v1`을 호출하므로 한 곳에서 연 세션을 다른 곳에서도 볼 수 있습니다.
- **Rust 워크스페이스**: 전송 비종속 코어(`sf-core`)와 TCP·UDP·DDS 어댑터로 분리되어 있습니다. WASM 번들은 쓰지 않고 `sf-web`이 Leptos SSR 화면과 정적 JS로 동작합니다.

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

### 아키텍처와 기술 스택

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

Rust 1.80+(edition 2021), `axum` HTTP/SSE + Leptos SSR 웹 화면, 기본 DDS 백엔드 `dust_dds` 0.13, 메시지·시나리오 형식은 `serde` / `serde_json`. 설계: [`docs/02-design.md`](docs/02-design.md) · 동등성 체크리스트: [`docs/01-legacy-analysis.md`](docs/01-legacy-analysis.md)

## 빠른 시작 (Rust)

기본 빌드는 DDS에 `dust_dds`를 쓰며 상용 SDK, `NDDSHOME`, 라이선스 파일이 필요 없습니다.

```sh
cargo test --workspace
cargo test -p sf-udp -- --ignored   # 멀티캐스트, 네트워크 환경에 따라 다름
cargo build --release --workspace   # target/release/horai, sf-web
```

`horai status`는 실행 중인 서버의 DDS 백엔드를 보여 줍니다. `rtps`는 `dust_dds`, `connext`는 RTI Connext입니다.

### 첫 사용 예 (브라우저)

```sh
cargo run -p sf-web        # http://127.0.0.1:3210, 토큰 파일의 위치를 출력합니다
```

1. 브라우저에서 `http://127.0.0.1:3210`을 열고 **샘플** → 루프백 샘플(예: `robot_topics.xml`·`robot_qos.xml`을 불러오는 *배달 로봇 제어*)을 선택하거나, DDS 화면에서 직접 XML 문서를 불러옵니다.
2. 토픽과 방향을 고른 뒤 발행·구독하거나, **시나리오** 탭에서 프로토콜별 예제 단계를 불러와 **실행**으로 단계별 통과/실패를 확인합니다.
3. 로그를 필터링·일시정지하고, 프레임을 선택해 인스펙터에서 보거나 CSV/JSON으로 내보냅니다.
4. 처음에는 **가이드**의 프로토콜별 튜토리얼을 따라 해 볼 수 있습니다.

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
| `POST /login` | 토큰을 화면용 쿠키로 교환(원격 접속을 허용한 서버) |
| `GET·PUT·PATCH /environment`, `POST /environment/reset` | 연결 모드와 환경 네트워크 설정 조회, 전체 교체, 부분 변경, 초기화 |
| `GET /interfaces` | 네트워크 어댑터 목록(IPv4 브로드캐스트 주소 포함) |
| `GET /firewall` | Windows 방화벽 TCP/UDP 인바운드 허용 여부 조회(읽기 전용) |
| `GET /samples`, `POST /samples/{id}/start`, `POST /samples/{id}/stop` | 프로토콜별 원클릭 루프백 샘플 목록(시나리오 단계 `steps` 포함)·시작·중지 |
| `GET·POST /sessions`, `GET·DELETE /sessions/{id}` | 세션. `DELETE ?keep_log=true`는 로그를 남깁니다 |
| `GET /sessions/{id}/topics` | 토픽 기반 DDS 세션의 토픽·타입·적용 QoS 조회 |
| `POST /sessions/{id}/send` | `text`·`json`·`hex`·`blocks` 중 하나, 선택: `checksum`, `to`, `req_id` |
| `GET /sessions/{id}/frames?after=&filter=&limit=`, `…/frames/{seq}/dissection` | 프레임과 디섹션 |
| `GET /sessions/{id}/events?after=&filter=` | SSE. `Last-Event-ID`로 이어받습니다 |
| `GET /sessions/{id}/stats`, `…/export?format=csv\|json&bom=` | 통계, 내보내기 |
| `POST /packets/build`, `/packets/checksum`, `GET /filters/check?filter=` | 조립, 체크섬, 필터 검사 |
| `POST /dds/documents` | QoS 문서와 토픽·타입 문서를 함께 읽어 도메인·참가자·토픽·QoS 프로필·문제 위치 반환 |
| `GET /dds/schema?file=`, `POST /dds/schema?source=`(둘 다 선택: `participant`, `writer`) | 서버의 XML 파일 또는 본문의 XML |
| `GET·POST /scenarios`, `GET·DELETE /scenarios/{name}` | 저장된 시나리오 |
| `POST /sessions/{id}/scenarios/run`, `GET /runs?session=`, `GET /runs/{id}?wait_ms=`, `POST /runs/{id}/stop\|pause\|resume` | 시나리오 실행과 이력(최근 100개, 서버 재시작 전까지) |
| `GET /sessions/{id}/record`, `POST …/record/start?mode=new\|append`, `…/record/stop` | 녹화 |

오류는 항상 `{"code","message","field","retryable"}`이며 일부에는 `details`가 붙습니다. 전체 엔드포인트는 `crates/sf-web/src/api.rs`에도 정의되어 있습니다.

| 환경 변수 | 뜻 |
|---|---|
| `HORAI_ADDR` | 주소와 포트. 기본 `127.0.0.1:3210`. 루프백이 아닌 주소는 `HORAI_ALLOW_REMOTE=1`일 때만 가능 |
| `HORAI_ALLOW_REMOTE=1` | 다른 컴퓨터의 접속을 허용(`HORAI_ENV=docker\|kubernetes`도 같음). 기본 주소가 `0.0.0.0:3210`이 됩니다 |
| `HORAI_ALLOWED_HOSTS` | 받아들일 `Host` 이름(쉼표로 구분). 원격 접속을 허용하면 기본은 모두 |
| `HORAI_API_TOKEN` | 토큰을 직접 지정. 없으면 데이터 폴더의 `api-token` 파일을 만들어 씁니다 |
| `HORAI_NO_AUTH=1` | 토큰 검사를 끕니다(루프백 전용). Host·Origin 검사는 유지됩니다. 다른 컴퓨터가 접속할 수 있는 서버는 이 설정으로 시작되지 않습니다 |
| `HORAI_DATA_DIR` | 토큰, 시나리오, 환경 설정을 두는 폴더 |

**접속 권한.** 루프백에서는 브라우저 화면을 토큰 없이 쓰고, 다른 프로그램은 토큰이 필요합니다. 다른 컴퓨터가 접속할 수 있는 서버(루프백이 아닌 주소 또는 추가 허용 Host)에서는 브라우저 헤더를 믿을 수 없으므로 `/api/v1`의 *모든* 요청에 토큰이 필요합니다. 이때 화면은 토큰을 한 번 묻고 `POST /api/v1/login`에서 `HttpOnly` 쿠키로 바꾸며, 쿠키는 서버를 다시 시작할 때까지 유효합니다. 컨테이너에서는 `/data/api-token`에 토큰이 있으며(`docker compose exec horai-bridge cat /data/api-token`), `HORAI_API_TOKEN`으로 직접 정할 수도 있습니다. 서버는 평문 HTTP를 쓰므로 신뢰할 수 없는 네트워크에서는 앞단에 TLS를 두세요.

**환경 설정.** `PATCH /environment`는 준 항목만, 전부 아니면 전무로 바꿉니다. `null`이나 `clear_fields`는 선택 항목을 비우고, 모르는 이름은 거부합니다. `POST /environment/reset`은 감지된 기본값이나 `preset`으로 되돌립니다. `HORAI_*` 변수로 고정된 항목은 값이 바뀌지 않으며 `ignored_locked_fields`로 알려 줍니다. `PUT`은 지금처럼 전체를 바꿉니다. DDS 세션은 요청에 없는 네트워크 설정을 여기서 이어받고, 저장된 `dds_discovery: local_only`는 `local_only`와 `network`를 적지 않은 세션에 적용됩니다.

### 명령줄 (`horai`)

`horai`는 서버를 시작하고, 실행 중인 서버를 조작합니다. 명령 하나가 `/api/v1` 호출 하나이므로 여기서 연 세션은 브라우저에도 보입니다.

```sh
cargo install --path crates/horai-cli   # 또는: cargo run -p horai-cli -- <명령>
horai serve                             # http://127.0.0.1:3210 에서 화면과 API

ID=$(horai session create --transport udp --bind 127.0.0.1:0 --target 127.0.0.1:9001)
horai send $ID --text PING              # 또는 --hex "02 03", --json '{"id":7}', --blocks '[...]'
horai frames $ID --filter 'rx && payload contains "PONG"' --wait-ms 2000
horai watch $ID --filter rx             # 메시지를 실시간으로 출력, Ctrl+C로 종료
horai watch $ID --count 5 --timeout-ms 10000 --reconnect
horai frames $ID --all                  # 한 페이지가 아니라 로그 전체
horai send $ID --text PING --repeat 10 --interval-ms 200
horai dissect $ID 1
horai scenario run $ID test.json        # 파일 또는 저장된 이름. 통과하지 못하면 종료 코드 1
horai scenario run $ID test.json --no-wait     # 이후: scenario run-get RUN --wait-ms 5000
horai scenario run-control RUN stop     # 또는 pause, resume
horai scenario runs                     # 진행 중이거나 끝난 실행 이력
horai record start $ID                  # ... 통신 ...; --mode append는 이전 녹화에 이어서
horai record stop $ID --save smoke
horai export $ID --format csv --bom -o log.csv   # --bom은 Excel용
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
horai session create --transport dds --document topics.xml --document qos.xml \
  --topic RobotOrder=both,pub-qos=Lib::Reliable,sub-qos=Lib::BestEffort \
  --interface eth1 --unicast-peers 10.0.0.5:7400      # 나머지는 `horai env get`의 값
horai session topics $ID                # 사용 중인 타입과 QoS
horai env set --interface eth1 --mtu 1450 && horai env set --clear mtu && horai env reset
horai serve --allow-remote --allowed-host horai.example:3210 --data-dir /srv/horai
```

`--topic`은 `이름[=publish|subscribe|both][,type=T][,qos=P][,pub-qos=P][,sub-qos=P]` 형식이며, 빈 프로파일은 DDS 기본값을 뜻합니다. `--interface`에는 UDP와 DDS 모두 어댑터 이름이나 IPv4 주소를 쓸 수 있습니다.

TCP 서버가 보내는 메시지는 모든 클라이언트에 가며, `--to`에 `session get`의 `peers` 중 하나를 적으면 그 클라이언트에만 갑니다. XML에 참가자가 여러 개면 `--writer`와 `--reader`는 `--participant`로 고른 참가자 안에서만 찾고, 없는 이름이면 있는 이름을 나열하며 거부합니다. `--qos`는 라이터와 리더의 QoS를 XML에 있는 프로파일로 바꿉니다. `--xml-file`에는 `.idl` 파일도, `--xml`에는 서버에 있는 모든 스키마 파일을 쓸 수 있습니다.

이 밖에 `status`, `health`, `firewall`, `interfaces`, `session list|get`, `filter`, `packet build|checksum`, `dds schema`(`--participant`, `--writer`), `record get`, `scenario list|get|save|delete`, `stats`가 있습니다. `horai <명령> --help`를 참고하세요. `--blocks`와 시나리오 파일 예시도 들어 있습니다.

- `--url`(`HORAI_URL`)로 서버를 고릅니다. `--token`(`HORAI_API_TOKEN`)은 서버가 이 PC의 같은 사용자로 실행 중이 아닐 때만 필요하며, 그 외에는 저장된 토큰을 씁니다.
- `--json`은 서버의 응답을 JSON으로 출력합니다. `send`에서는 `--json`이 보낼 내용이므로 `horai --json send ...`처럼 앞에 붙입니다.
- `--output-format text|json|ndjson`은 `send`를 포함한 모든 명령에 쓸 수 있습니다. `ndjson`은 목록의 항목을 한 줄에 하나씩 출력하며, `--json`은 `json`과 같습니다.
- `--http-timeout-ms`(`HORAI_HTTP_TIMEOUT_MS`)는 응답이 시작되기를 기다리는 시간으로, 기본 60초입니다.
- 이미 없는 세션을 닫아도 `already_closed`로 성공하므로 다시 실행해도 됩니다.
- 종료 코드: 0 성공, 1 그 밖의 실패(시나리오 실패·중지 포함), 2 잘못된 사용법, 3 서버에 연결할 수 없음, 4 토큰·Host 거부, 5 없는 대상, 6 시간 초과, 7 현재 상태에서 불가능(닫힌 세션, 거부된 메시지 등). 3~7은 이전에 1이었습니다. 오류와 경고는 stderr로 나옵니다.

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

도구 외에 다음을 제공합니다.

- **구조화된 결과**: 모든 도구에 annotations(읽기 전용, 파괴적 등)와 `outputSchema`가 있고, 텍스트와 함께 `structuredContent`를 돌려줍니다. 목록과 텍스트는 `result` 아래에 있습니다.
- **리소스**: `horai://capabilities`(양쪽의 버전과 기능, 서버가 꺼져 있어도 읽을 수 있음), `status`, `sessions`, `environment`, `interfaces`, `samples`, `scenarios`, `runs`, 그리고 `horai://sessions/{id}`와 그 아래 `/frames`, `/stats`, `/topics`, `horai://scenarios/{name}`, `horai://runs/{id}`.
- **프롬프트**: `inspect-session`, `exercise-connection`, `diagnose-dds`.
- **진행 상황과 취소**: 기다리는 호출(`repeat`를 준 `send`, `wait_ms`를 준 `get_frames`, `run_scenario`, `get_run`)은 클라이언트가 `progressToken`을 보내면 진행 상황을 알립니다. `notifications/cancelled`를 받으면 응답 없이 끝나며, 취소된 `run_scenario`가 시작한 실행도 멈춥니다.

`horai`가 `PATH`에 없으면 실행 파일의 전체 경로를 적습니다. 다른 주소의 서버를 쓰려면 `"env": { "HORAI_URL": "..." }`를 추가합니다(OpenCode는 `environment`).

## 호환성과 검증 상태

| 항목 | 상태 |
|---|---|
| Rust 툴체인 | 1.80+(edition 2021), 기본 feature 빌드에 DDS SDK 불필요 |
| CI(`.github/workflows/ci.yml`) | Ubuntu·Windows에서 `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` 및 추적 XML 파싱 검사 |
| TCP / UDP | 루프백에서 클라이언트/서버·유니캐스트/브로드캐스트/멀티캐스트 테스트. `--ignored` 멀티캐스트 테스트는 네트워크 환경에 따라 다름 |
| DDS / RTPS | `dust_dds` 0.13, UDPv4. Windows에서 `horai` 프로세스 두 개 사이의 발행/구독 왕복 확인. 다른 DDS 제품과는 **미검증**이며, `dust_dds`가 지원하지 않는 일부 QoS 정책·`@key` 정의는 화면에 보고합니다 |
| 선택 `connext` | 로컬 RTI Connext DDS 설치와 C 컴파일러 필요, 공개 CI에서는 실행하지 않음 |
| MAK RTI(HLA) | 설계만 있음, 설치본 확보 후 진행 예정 |
| 이전 .NET UI | [`archive/old-ui`](https://github.com/saturnone1/HORAI/tree/archive/old-ui) 브랜치 보관, Rust 워크스페이스 빌드에는 포함되지 않음 |

## 라이선스

저장소에 라이선스 파일이 없어 기본적으로 모든 권리가 소유자에게 있습니다. `dust_dds`, RTI Connext DDS 등 패키지는 각자의 라이선스를 따르며, 라이선스 파일·개인 키·실제 사용자 데이터는 소스 번들에 포함하지 않습니다.

## 기여 안내

이슈와 PR을 환영합니다. PR을 열기 전에 CI와 같은 `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`를 실행하고, 사용자에게 보이는 변경은 `README.md`와 `README.ko.md`를 함께 갱신해 주세요. 자격 증명·개인 키·실제 사용자 데이터·SDK 라이선스 파일은 커밋하지 마세요.
