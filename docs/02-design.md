# 02. Rust 전면 교체 설계

상태 표기: **[검증]** 이 PC에서 실제로 실행해 확인 / **[조사]** 헤더·문서·저장소 확인만 / **[가정]** 아직 확인 못 함.

## 1. 원칙

1. 통신 계층은 **Connext SDK의 C API만** 사용한다(DDSClient 미사용). 타입·토픽·QoS·엔티티는 XML만으로 정의한다. 코드 생성(`rtiddsgen`) 없음.
2. DDS / MAK RTI(HLA) / TCP / UDP는 **서로 다른 모델**이다. 공통 trait은 최소한(수명주기·이벤트·봉투)으로 두고, 차이는 `Capabilities`로 드러낸다. 억지 통일(예: HLA에 QoS 필드 추가, UDP에 "연결됨" 상태 부여)은 하지 않는다.
3. 상용 SDK 파일(헤더·라이브러리·라이선스·nupkg)은 저장소에 두지 않는다. SDK 없이 `cargo build/test`가 통과해야 한다. SDK 연동은 `--features connext` 같은 opt-in feature로만 켠다.
4. 사실과 가정을 구분해 문서화한다.

## 2. 전송 어댑터 추상화

### 2.1 무엇을 공유하고 무엇을 공유하지 않는가

| 축 | DDS (Connext) | HLA (MAK RTI) | TCP | UDP |
|---|---|---|---|---|
| 발견 | 자동(도메인·QoS·peers) | 페더레이션 실행 join(RTI가 멤버십 관리) | 명시 주소(connect/listen) | 주소·멀티캐스트 그룹 |
| 타입 정의 | XML 타입(DynamicData) | FOM/FDD XML(객체 클래스·인터랙션) | 프레이밍 + 코덱 | 데이터그램 + 코덱 |
| QoS | 엔티티별 풍부한 프로필 | 전송 유형·순서 유형(DDS식 QoS 아님) | 소켓 옵션 | 소켓 옵션(손실·중복·순서 뒤바뀜 노출) |
| 시간 | source timestamp(벽시계) | **논리 시간**(벽시계와 비교 불가) | 없음(수신 시각만) | 없음 |
| 상대(peer) | 토픽 기준, 개별 지정 불가 | 페더레이트/객체 인스턴스 | 연결별 | 주소별 |
| 상태 이벤트 | 매칭/미매칭, 생존성 | 페더레이트 join/resign | 연결/해제 | 없음 |

코드 위치: `crates/sf-core` — 이 표를 `Capabilities { discovery, types, qos, time, ... }` enum으로 표현. UI는 이를 보고 지연 차트(시간 도메인이 `SourceWallClock`일 때만), peer 선택, QoS 편집기 등을 켜고 끈다. **[검증: 컴파일·테스트]**

공유하는 것 (`Transport` trait, 동기·스레드 기반):

```text
capabilities() -> &Capabilities
send(endpoint, payload, to: Option<peer>) -> Result<()>
poll(timeout) -> Result<Option<Event>>     // Event = Message | Status
close()
Message { endpoint, payload: Structured(json) | Bytes, peer?, received_at, source_time?{domain,nanos} }
```

공유하지 않는 것: 엔드포인트 **설정**. DDS 토픽과 TCP 스트림은 설정 모양이 다르므로 각 어댑터 크레이트가 자기 타입(`DdsConfig`, `TcpConfig`, `UdpConfig`, 장래 `HlaConfig`)을 가지고 serde로 직렬화한다. 상위(앱)는 `{ "transport": "tcp", ... }` 태그로 레지스트리에서 어댑터를 만든다(3단계).

동기/스레드 모델을 택한 이유: Connext C API가 블로킹/폴링 스타일이고 HLA RTI도 `evokeCallback` 방식이라 async 이득이 작고, UI 프레임워크 선택(§6)과 독립이다. tokio가 필요하면 어댑터 바깥(서버)에서만 쓴다. **[결정 아님, 변경 가능]**

### 2.2 메시지 타입 정의 방식

- **DDS**: RTI XML `<types>` + `<domain_library>` + `<domain_participant_library>`(XML App Creation) 한 파일(또는 여러 파일)을 `DdsConfig.xml_path`로 지정. 엔티티 이름(`Publisher::Writer`)으로 송수신. 샘플은 JSON ↔ `DynamicData`(`DDS_DynamicDataFormatter_to_json/from_json`). **[검증: 아래 §3.2]**
  - 기존 `samples/dds/DDSSim.xml`(`<types>`만 있는 계약 XML)은 그대로 읽을 수 있으나, XML App Creation용 `domain`/`participant` 정의가 추가로 필요하다. 이 파일을 생성/보강하는 도구는 3단계 과제(결정 D2의 일부).
- **TCP/UDP**: `Framing`(길이 접두 1/2/4바이트·엔디언, 구분자, 고정 길이, raw) + `Codec`(raw 바이트, JSON). 프레임 크기 상한으로 악의적 피어에 의한 무한 버퍼링을 막는다. **[검증]** 이진 필드 레이아웃(고정 오프셋 구조체 정의, 예: XML/TOML로 필드·타입·엔디언 선언)은 **아직 없음** — 3단계 `Codec::Layout`으로 설계 예정. 다른 시스템과 이진 호환이 필요한지 소유자 확인이 필요하다(D8).
- **HLA**: FOM/FDD XML(IEEE 1516-2000). 객체/인터랙션을 이름으로 다루고 속성값은 인코딩된 바이트. 타입 해석(HLAfixedRecord 등)은 FOM 기반 코덱 필요. **[조사]**

## 3. Connext (DDS)

### 3.1 FFI 범위 — 설치된 SDK 헤더로 확인 [조사]

대상: `C:\Program Files\rti_connext_dds-7.3.1` (Windows x64, `lib/x64Win64VS2017/nddsc.lib/.dll`, `nddscore`). 헤더는 `include/ndds/ndds_c.h`, `dds_c/*.h`. 설치본 문서 `doc/manuals/connext_dds_professional/`(extensible_types_guide, qos_reference, properties_reference 등)와 `doc/api`가 있음. 확인한 C API 요소:

- XML App Creation: `DDS_DomainParticipantFactory_create_participant_from_config(_w_params)`, `DDS_DomainParticipant_lookup_datawriter_by_name / lookup_datareader_by_name`
- XML 로딩: `DDS_DomainParticipantFactory_set_qos`의 `profile.url_profile`, `load_profiles/reload_profiles`
- 동적 타입: `DDS_DomainParticipantFactory_get_typecode_from_config`, `DDS_DomainParticipant_get_typecode`, `DDS_DynamicDataTypeSupport_*`, `DDS_DynamicData_*`
- JSON: `DDS_DynamicDataFormatter_to_json / from_json(_w_params)` (`dds_c_dynamicdataformatter.h`)
- 읽기/쓰기: `DDS_DynamicDataWriter_write`, `DDS_DynamicDataReader_take/return_loan`(헤더 매크로 `DDS_DATAWRITER_C/DDS_DATAREADER_C`가 생성)
- 상태: `DDS_DataWriter_get_publication_matched_status`, `DDS_DataReader_get_subscription_matched_status`

**왜 직접 바인딩이 아니라 얇은 C shim인가**: `DDS_SampleInfo`, `DDS_DynamicDataSeq`, 각종 `*_INITIALIZER` 매크로와 `NDDS_DLL_VARIABLE`로 가져오는 전역 변수(`DDS_HANDLE_NIL` 등)는 Rust에서 손으로 재선언하면 Connext 버전이 바뀔 때 조용히 깨진다. `crates/sf-dds/shim/sf_dds_shim.c`(우리 코드, SDK 헤더는 빌드 시 `NDDSHOME`에서 `#include`)가 이를 숨기고 Rust에는 10개 미만의 단순 함수(`open/close/write_json/take_json/matched`)만 보인다. bindgen은 libclang 의존이라 채택하지 않음(이 PC에 없음). 다른 대안(전체 `-sys` bindgen)은 D2에서 선택.

알려진 한계(shim 주석에도 기록):
- Connext factory는 프로세스당 하나이므로 `url_profile`은 프로세스 전체가 공유한다(같은 URL은 중복 등록하지 않음). XML을 세션마다 완전히 격리하려면 세션별 프로세스 또는 `QosProvider` 기반 재설계 필요.
- `poll`은 2 ms 주기의 take 폴링이다. WaitSet/리스너로 교체 예정(4단계).
- 타입 메타데이터(UI 폼 생성용)를 TypeCode에서 꺼내는 API는 아직 연결 안 함(`get_typecode`는 확인만).

### 3.2 실제로 확인한 것 [검증]

- `cargo build -p sf-dds --features connext`: MSVC(`cl.exe` 14.52)로 shim 컴파일 + `nddsc/nddscore` 링크 성공.
- `cargo test -p sf-dds --features connext`: **XML 한 파일만으로** 두 참가자(Pub/Sub, 도메인 87, UDPv4 루프백 127.0.0.1 한정)가 발견·매칭되고, JSON 샘플 `{id, name, value, active}`이 발행 → 수신 → 동일 JSON으로 복원, source timestamp 수신, 존재하지 않는 writer·타입이 안 맞는 JSON·없는 XML이 오류로 표면화(패닉 없음). 라이선스는 설치본의 기존 라이선스를 사용(저장소에 복사하지 않음).
- 확인 못 한 것: Linux 빌드, 멀티 호스트 발견, 대용량/장시간, 복합 타입(시퀀스·유니온·중첩·enum) JSON 왕복, QoS 프로필 변경 반영, 라이선스 없는 환경의 오류 메시지.

### 3.3 빌드 분리

- 기본: `cargo build/test` → SDK 불필요. `DdsTransport::open`은 `Error::Unsupported`로 무엇이 없는지 알려준다. **[검증]**
- opt-in: `NDDSHOME` 설정 + `--features connext`. 런타임에 RTI `lib/<arch>`가 `PATH`/`LD_LIBRARY_PATH`에 있어야 한다. 전역 환경 변수를 바꾸지 않고 명령 단위로 지정한다(README 참고).

## 4. MAK RTI (HLA) [조사] — 보류

**결정(2026-12-27, 소유자): MAK RTI 설치본이 없어 뒤로 미룬다.** 일정은 정하지 않았고, 설치본(4.6.1 헤더·라이브러리·라이선스)을 확보하면 다시 시작한다. `sf-core`의 `TransportKind::Hla` 등 구분만 남겨 두고 `sf-hla` 크레이트는 만들지 않는다. 아래는 그때 쓸 조사 내용이다.

- 저장소 `MAKRTI_Client`(github.com/saturnone1, Apache-2.0): C++17 코어 + **C ABI**(`include/makrti/c_api.h`) + C# P/Invoke. FDD와 client bindings XML에서 typed 메시지/코덱을 **생성**한다. 현재 transport는 **Mock만** 구현되어 있고, **MAK RTI 4.6.1 어댑터는 SDK 확인 전이라 미구현**이라고 README에 명시.
- 이 PC에는 MAK RTI **미설치**(Program Files·루트·환경 변수 확인). 따라서 HLA 쪽은 어떤 것도 실행 검증하지 못했다.
- 기존 C ABI(`makrti_aircraft_t`, `makrti_weapon_fire_t`)는 **생성된 고정 타입용**이라 "XML만 있으면 통신"이라는 요구와 맞지 않는다. 런타임에 FOM을 읽고 클래스·속성을 이름으로 다루는 **범용 C shim**(객체 클래스 publish/subscribe, 속성 인코딩 바이트, 인터랙션 송수신, 콜백 → 큐)이 필요하다.
- 권장 구조: MAK RTI C++ API(IEEE 1516-2000 SISO DLC) ← 얇은 C shim(`extern "C"`, 예외·STL이 경계를 넘지 않음, 단순 구조체) ← Rust `sf-hla`(feature `makrti`). shim의 위치는 D3(MAKRTI_Client에 추가 vs 이 저장소 `crates/sf-hla/shim`).
- 선결 조건(MAKRTI_Client 문서 `docs/build.md`와 동일): MAK RTI 4.6.1 설치본의 헤더·라이브러리·예제·ABI 확인, 라이선스, Windows/Rocky 9 빌드 방식. HLA는 논리 시간·`tick/evoke` 모델이 달라 `poll()`이 `evokeCallback`을 구동하는 형태가 될 것이다.

## 5. 라이선스·저장소 위생

- 커밋 금지: Connext/MAK 헤더, `.lib/.dll/.so`, nupkg, `rti_license.dat`, 사내 주소·비밀값. `.gitignore`에 `/sdk/`, `rti_license.dat`, `/target/` 추가.
- 우리 shim은 SDK 헤더를 **복사하지 않고** `#include`만 한다. 함수 시그니처를 손으로 옮긴 `extern "C"` 선언은 우리 shim 함수에 대한 것이며 RTI 헤더 내용이 아니다.
- RTI 라이선스 조항상 shim/FFI 소스 공개와 런타임 재배포 가능 범위는 **법무 확인 필요** [가정]. 설치본의 `RTI_License_Agreement.pdf`를 소유자가 확인해야 한다.
- **결정(2026-12-27, 소유자): RTI nupkg는 추적에서만 뺀다.** `rti.connextdds*.nupkg` 3개(약 24MB)를 추적에서 제거하고 `.gitignore`로 막았다. **과거 커밋에는 그대로 남아 있다**(이력 재작성 안 함). 로컬 빌드는 각자 RTI 설치본에서 `legacy/rti/nupkg/`로 복사한다(`legacy/rti/nupkg/PLACE_NUPKG_HERE.txt`). GitHub CI는 이 패키지를 쓰지 않는다.
- CI는 SDK 없는 기본 feature만 빌드·테스트한다(GitHub 호스티드 러너). SDK 연동 테스트는 SDK가 있는 자체 러너/로컬에서만(비공개).

## 6. UI 기술: Leptos 웹 화면

**결정(2026-12-27, 소유자): Leptos 웹 화면으로 만든다.** **첫 수직 흐름 구현(2단계 착수)**: `crates/sf-app`(전송 비종속 `Profile`/`Session`, 최근 50건 이력), `crates/sf-web`(axum 서버 + Leptos SSR 화면 + WebSocket 세션). 화면은 서버에서 Leptos로 렌더링하고, 상호작용은 정적 JS(`session.js`)가 맡는다. **WASM(hydrate) 빌드는 아직 쓰지 않는다** — 이 PC에 `wasm32` 타깃·trunk가 없고 전역 설치를 하지 않기로 했기 때문이다(결정 필요: 4단계에서 CSR/hydrate 전환 여부). 문구는 `ko.json` 키로 분리했다. 서버는 `127.0.0.1:3210`에만 바인딩하고 WebSocket은 Host/Origin을 검사한다. DDS는 `--features connext`일 때만 켜지며 XML은 작업 폴더의 상대 파일명만 허용한다. 화면은 통신 시험 콘솔 성격으로 다듬었다: 상단 송수신 카운터/속도/연결 시간, 텍스트·HEX 송신과 반복 전송, 최근 보낸 메시지·최근 연결 저장(브라우저 localStorage), 수신 로그의 방향·시각·바이트·텍스트/HEX 보기·필터·검색·일시정지·CSV 내보내기·지우기(최대 2,000건, 프레임당 한 번만 DOM 갱신), 라이트/다크, 접이식 패널(눌러서 펼침 표시)과 드래그 분할선, 좁은 폭 대응. WebSocket 명령은 `{"text"}` 또는 `{"hex"}` JSON이다. 캡처: `docs/screens/`(이전 화면은 `docs/screens/before/`). 실행: `cargo run -p sf-web`. 아래 비교는 결정 근거로 남긴다.

요구 맥락: 한국어 UI, 스키마로 자동 생성되는 중첩 폼, 수천 행 이력 표, 실시간 차트, 기존 배포가 Docker/k8s 웹 앱, Windows 엔지니어 데스크톱 사용, 포인터는 DDS/HLA SDK가 서버/PC 측에만 있음.

| 후보 | 장점 | 단점/위험 |
|---|---|---|
| **Leptos** (Rust 웹, axum 백엔드) | 브라우저의 성숙한 한글 IME·접근성·가상 스크롤·차트(JS interop) 사용. 기존 웹·k8s 배포 유지, 원격 접근, SDK는 서버에만 필요. UI와 전송이 JSON/WebSocket API로 분리되어 테스트 쉬움 | WASM 번들·빌드 체인 복잡, 차트/데이터 그리드 생태계 작음(JS 라이브러리 필요), 단일 exe 배포는 서버 내장 정적 자원으로 해결 |
| egui | 가장 빠른 프로토타입, 순수 Rust 단일 exe | 한글 IME·접근성 약함(폰트 직접 포함), 큰 표/텍스트 편집 UX 한계, 즉시모드로 복잡한 폼 유지 비용 |
| Iced | Elm 구조라 상태 관리 명확, 네이티브 | 위젯·표·IME 성숙도 낮음, 스키마 생성 폼은 직접 구현량 많음 |
| Slint | 선언형, 네이티브 품질, i18n 지원 | **라이선스(GPLv3 / 로열티프리 조건 / 상용)**를 공개 저장소 정책과 맞춰야 함, 큰 동적 폼은 `.slint` 정적 정의와 충돌 |

**선택 근거: Leptos + axum**(서버 프로세스가 어댑터를 소유, 브라우저 UI). 근거: (1) 한글 입력·표·차트·접근성은 브라우저가 가장 안정적이고, (2) 현행 사용 방식(웹 앱, Docker/k8s, 원격)과 연속적이며, (3) 상용 SDK가 서버 한 곳에만 필요하고, (4) UI 선택이 틀려도 `sf-core` + 어댑터는 영향받지 않는다. 데스크톱 단독 도구로 한정한다면 egui가 차선(속도)이다. **프로토타입으로 비교 검증하지 않았다 — 판단이며 실측 아님.** (UI 크레이트의 최신 버전·유지 상태는 웹으로 확인하지 않았다 → 4단계 착수 시 재확인.)

## 7. 저장소 구조 (이번 변경으로 생김)

```text
legacy/            기존 .NET/Blazor 전체 (git mv, 이력 보존; 빌드·CI 경로 보정)
crates/
  sf-core/         Transport trait, Capabilities, Message, wire(Framing/Codec)
  sf-tcp/          TCP 어댑터 (client/server)
  sf-udp/          UDP 어댑터 (unicast/multicast)
  sf-dds/          Connext 어댑터 (feature connext, C shim)
  (sf-hla/)        보류: MAK RTI 설치본 확보 후, feature makrti
docs/              분석·설계
```

legacy 이동: 모든 추적 파일을 `legacy/` 아래로 `git mv`(별도 커밋 → `git log --follow` 가능). `ASAP.csproj`·테스트·`ModuleCatalog.Tests.proj`의 `DDSClient` 상대 경로를 한 단계 깊게, `Dockerfile`·`Dockerfile.dockerignore`·`deploy/README.txt`·`eng/test-dds-integration.ps1`의 컨텍스트/경로를 `legacy/` 기준으로 보정, `ci.yml`의 `appsettings.json` 경로 보정. 루트의 `.github`, `.gitignore`, `.editorconfig`만 남김. **legacy .NET 빌드는 이 PC에서 이동 전에도 실패**(분석 문서 §6)해서 이동 후 빌드 성공은 확인하지 못했고, XML/JSON 구문 검사(CI가 하는 일)만 동일하게 통과하는지 확인했다.

## 8. 단계 계획

| 단계 | 내용 | 완료 기준 |
|---|---|---|
| 1 (이번) | 분석·설계·legacy 이동·워크스페이스·TCP/UDP·DDS 최소 | 이 문서, `cargo test --workspace` 통과, DDS XML pub/sub 1건 |
| 2 | 세션/프로필 계층(`sf-app`): 연결 설정 스키마, 트랜스포트 레지스트리, 세션 수명주기, 수신 링 버퍼, 이력/카운트, 트리거 엔진 | DDS·TCP·UDP 비종속으로 F1·F7·F8·F9 동작, 단위/통합 테스트 |
| 3 | DDS 심화: 타입 메타(TypeCode→스키마), 복합 타입 왕복, QoS 파일 편집/적용, WaitSet, Linux 빌드; TCP/UDP 이진 레이아웃 코덱 | F3·F4·F6 동등성, 복합 타입 테스트 |
| 4 | UI(Leptos 웹 화면), 시나리오·지연 차트, i18n | F6·F10·F11·F14 |
| 5 | 패키징·배포(컨테이너/설치본), legacy 폐기 판단, 데이터 이관 도구(선택) | 운영 전환 |
| 보류 | HLA: MAK RTI 설치본 확보 후 재개 → 범용 C shim → `sf-hla` | MAK 설치된 환경에서 federation join·객체/인터랙션 왕복 |
