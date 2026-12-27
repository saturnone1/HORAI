# 01. 현행(legacy) Signal Forge 분석 — Rust 동등성 체크리스트

기준: `main`(a54a72c) 전체를 `legacy/`로 이동한 상태. 코드 위치는 `legacy/` 기준. `legacy/`는 이후 `main`에서 제거했고 `archive/old-ui` 브랜치에 보관한다. 샘플 XML 두 개는 `docs/samples/`로 옮겼다.

## 1. 한눈에

| 항목 | 현행 |
|---|---|
| 형태 | .NET 9 + Blazor Server + MudBlazor 웹 앱 (`ASAP.csproj`, 이름은 옛 코드명) |
| DDS 접근 | **DDSClient**(별도 저장소) Core + 코드 생성된 C# 메시지 모듈 DLL (`DdsAmbassador.Messages.*.dll`) |
| 규모 | 소스 약 8천 줄(서비스·DDS 약 2.9천, Razor 약 3.9천). `DdsSessionPanel.razor` 2022줄, `DdsSessionCreateForm.razor` 1004줄 |
| 배포 | Docker / Compose / Kubernetes(에어갭 포함), 오프라인 NuGet(`packages/`) |
| 테스트 | 콘솔형 통합 테스트·스모크 프로그램(xUnit 아님), 실제 RTI 필요한 것은 격리 컨테이너 |

## 2. 기능·화면 체크리스트 (Rust판 동등성)

화면은 사실상 `Pages/Workbench.razor` 한 장 + 세션 패널/생성 폼이다.

| # | 기능 | 현행 구현 위치 | Rust판 대응(단계) |
|---|---|---|---|
| F1 | 세션 생성/삭제/목록, 탭 전환에도 세션 유지, 오류 상태 표시 | `DdsSessionService`, `Workbench.razor` | 세션 = `Transport` 인스턴스. 코어 (2단계) |
| F2 | 프로필(연결 설정) 저장·버전·가져오기/내보내기(`connection.json`), 낙관적 충돌 감지, 구 Topics XML 읽기 호환 | `DdsProfileService`(646줄), `DdsProfileFiles` | 저장 포맷 재설계. 구 포맷 읽기는 선택(결정 D6) |
| F3 | QoS: 외부 `qos_profiles.xml` 편집·원문 수정, 사용 중 프로필 저장은 새 세션부터 적용 | `DdsConfigProfileEditor`, `DdsSessionQos` | DDS 어댑터가 XML을 그대로 사용(이번 단계에서 XML 로딩 검증) |
| F4 | 전송 설정: Domain ID, 발견 모드(유니캐스트/멀티캐스트/QoS), peers, 멀티캐스트 주소, 허용/차단 NIC, 송수신 버퍼 | `DdsTransportSettings`, `DdsSessionQos` | DDS 어댑터 설정 → QoS XML 조각 생성 (3단계) |
| F5 | 메시지 타입: 빌드된 모듈 DLL + 계약 XML을 `modules/`에 배치, 시작 시 검증(중복/불일치 시 실패) | `Dds/Modules/*`, `MessageModuleLoader` | **불필요해짐**: XML + DynamicData로 코드 생성 없이 타입 해석 |
| F6 | 타입 → 입력 폼 자동 생성(필드 트리, enum, 중첩, 시퀀스), JSON 편집 | `DdsTypeParser`(263줄), `SchemaFormField`, `JsonDataView`, `DdsJsonConverter` | 타입 메타(TypeCode/XML)에서 스키마 생성 (3~4단계) |
| F7 | 구독 시작/중지/재시작, 수신 이력(세션당 최근 50건)과 누적 카운트 | `DdsStateService`(428줄) | 어댑터 `poll`/이벤트 + 링 버퍼 (2~3단계) |
| F8 | 발행(1회), 발행 이력/결과 | `DdsStateService.Publish` | `Transport::send` (이번 단계: DDS/TCP/UDP 동작) |
| F9 | 트리거: 주기(Periodic), 다발(Bulk, 병렬 옵션), 수신 시 자동 발행(OnIncoming, 루프 차단, 최소 간격, 분당 상한), 최대 횟수 | `DdsTriggerService`(393줄), `DdsTrigger` | 전송 비종속 트리거 엔진 (3단계) |
| F10 | 시나리오: 단계(Step) 시퀀스, 단계별 반복·대기·실행 방식 | `DdsScenarioStep`, `DdsSessionPanel` | 전송 비종속 시나리오 (3~4단계) |
| F11 | 지연(latency) 계산·차트: source timestamp 대비 수신 시각 | `DdsLatencyChart`, `CalculateReceiveLatencyMs` | `Message.source_time` + `TimeDomain`. **HLA 논리시간/시간 없는 TCP·UDP는 계산 불가로 표시** |
| F12 | 구독 오류 이벤트, 치명 오류 시 세션 Faulted 표시 | `DdsParticipantHost.SubscriptionError` | `Event::Status(Warning)` / 오류 상태 |
| F13 | 발행 시 구독자 발견 대기 안 함(과거 메시지는 QoS durability 정책) | `DdsParticipantHost` | 동일 정책 유지 (DDS 어댑터) |
| F14 | 다국어: UI 문자열은 한국어 하드코딩 | Razor 전반 | i18n 키 도입 여부(결정 D7) |
| F15 | 운영: 단일 인스턴스, 쿠키/인스턴스 구분, 헬스·스모크, 에어갭 k8s | `eng/`, `k8s/`, `deploy/` | UI는 Leptos 웹 화면으로 결정(4단계) |

## 3. DDSClient 의존 지점

DDSClient API를 직접 쓰는 곳(= Rust에서 대체/삭제할 경계):

1. `src/Dds/DdsParticipantHost.cs` — `DdsClient` 한 개 = 세션 하나. 발행(`BindPublisher`), 구독 오류 이벤트, 종료 상태(`DdsShutdownState`), 구독자 대기. **전체 교체 대상.**
2. `src/Dds/Modules/*` (`BuiltMessageModule/Registry/Topic`, `MessageModuleLoader`) — 모듈 DLL을 리플렉션으로 로드해 타입·토픽을 코드로 등록. **불필요해짐(XML 직접 사용).**
3. `src/Services/DdsStateService.cs` — 타입드 수신 콜백(`DdsClient` 구독자). 구독자 핸들마다 독립 구독자 보유.
4. `src/Dds/DdsSessionQos.cs`, `DdsConfigParser.cs`, `DdsTopicSettings.cs` — UI 설정을 DDSClient가 소비하는 QoS XML/토픽 등록으로 변환. 변환 로직의 *의도*는 재사용 가능.
5. 빌드: `ASAP.csproj`가 `../DDSClient/DDS_Nuget` 프로젝트를 참조, `eng/BuiltModules.targets`가 `DDSClient/generated/BuiltModules.props`를 import. `Dockerfile`은 `DDSClient/` 소스를 COPY. **Rust 빌드는 DDSClient에 의존하지 않음.**
6. RTI 런타임: `Rti.ConnextDds.Extra/Native` NuGet 7.3.1(런타임 배포용).

## 4. 데이터 형식 목록

| 형식 | 위치 | 비고 |
|---|---|---|
| 메시지 계약 XML (RTI `<types>`) | `samples/dds/DDSSim.xml`, 모듈 옆 `Telemetry.xml` | RTI XML 타입 정의(struct/enum/module). **Rust판 입력으로 그대로 사용** |
| QoS 프로필 XML | `samples/dds/qos_profiles.xml` (`ReliableRealtime` 등) | 그대로 사용 |
| 연결 설정 `connection.json` | 프로필 저장소(`data/dds-profiles.json` + 버전 폴더) | 토픽·메시지 타입·방향·QoS 프로필 선택. 새 형식 정의 필요 |
| 프로필 저장 | `data/dds-profiles.json`, 버전별 폴더(연결 JSON·QoS XML·계약 스냅샷), 백업 | 이관 도구는 선택 사항 |
| 구 Topics XML | 읽기 전용 호환 경로 | 신규 생성 안 함 |
| 메시지 페이로드 | JSON (UI 편집·트리거·이력) | Rust판도 JSON ↔ DynamicData 사용(검증됨) |
| 모듈 배치 | `modules/*.dll + *.xml` | 폐기 |

## 5. 기본 브랜치에 없는 작업 브랜치

- 로컬/원격 `codex/xml-module-cicd` (원격 `origin/codex/xml-module-cicd`, 병합 기준 `dd00369`, 5 커밋, 51 파일 +1606/−129). **main에 병합되지 않음.** 다른 로컬 워크트리에 체크아웃되어 있음.
- 내용(파일명 기준 요약):
  - `d867306 feat: group XML module selections and prepare private CI deployment` — 모듈 그룹 선택 UI(`DdsModuleMessageSelect.razor`, `DdsMessageSelection.cs`), `tests/fixtures/ModuleGroups.xml`, 선택 프로브 테스트.
  - `a1c696f` / `69da5c8` / `6838dd0` — 로컬 GitLab 소스 게시, Windows 러너 등록, Harbor 레지스트리 푸시, 에어갭 k8s 인프라 매니페스트(`k8s/infrastructure/*`: gitlab, harbor, ci-rbac 등), Windows 이미지 전송.
  - `8edbb40 build: synchronize DDSClient with reviewed library updates` — DDSClient 변경 동기화.
- 판단: 내용 대부분이 (a) DDSClient 모듈 선택 UI, (b) 사내 CI/배포 인프라다. (a)는 Rust판에서 폐기 대상, (b)는 사내 인프라 성격이라 **공개 저장소에 병합 가치가 낮고 내부 호스트 표기가 있을 수 있음**(미검토 — 이번 단계에서 내용을 옮기거나 병합하지 않음). legacy로 옮길지·버릴지는 소유자 결정(D5).
- 이번 변경은 `main`에서 분기했으며 이 브랜치와 충돌 가능성이 큼(경로 전체가 `legacy/`로 이동). 병합 시 `git rebase`로 경로 이동을 따라가게 하려면 이동 커밋이 순수 rename이어야 하므로 **이동 커밋과 수정 커밋을 분리**했다.

## 6. 현행 빌드 상태(이 PC에서 확인한 것)

- `dotnet build legacy/ASAP.csproj -p:DDSClientRoot=<DDSClient 경로>`는 이 PC의 SDK(11.0.100)에서 Razor 관련 오류 27개로 **실패한다. 새 `main`(이동 전)에서도 동일한 27개 오류**라서 이동 때문이 아니다(SDK 버전 차이 추정, 원인 미조사). `global.json`/9.x SDK가 있는 환경에서의 빌드는 확인하지 못했다.
- CI(`ci.yml`)는 XML/JSON 구문 검사뿐이라 .NET 빌드는 원래 CI에 없다.

## 7. 공개 저장소 위생 이슈(소유자 확인 필요)

- `packages/rti.connextdds.7.3.1.nupkg`, `.extra`, `.native`(약 24MB)는 RTI 상용 바이너리다. 소유자 결정(2026-12-27)에 따라 **추적에서 제거**했고 `.gitignore`로 막았다. 과거 커밋에는 남아 있다. 놓는 방법은 `legacy/rti/nupkg/PLACE_NUPKG_HERE.txt`.
- README·배포 문서의 내부 경로/호스트 표기 여부는 별도 점검(`github-public-audit.md`)에 따른다. 이번 변경은 새 내용에 내부 주소를 넣지 않았다.
