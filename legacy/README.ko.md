# Signal Forge DDS

**한국어** · [English](README.md)

> **레거시(동결).** 기존 .NET/Blazor 구현입니다. Rust 재작성은 [저장소 루트](../README.ko.md)에 있습니다. 아래 명령은 `legacy/`에서 실행합니다.

> [DDSClient](https://github.com/saturnone1/DDSClient) 기반 웹 DDS 작업 도구입니다. 브라우저에서 메시지 모듈을 선택하고 토픽·QoS를 설정해 발행/구독할 수 있습니다.

![.NET](https://img.shields.io/badge/.NET-9-512BD4)
![Blazor](https://img.shields.io/badge/UI-Blazor%20%2B%20MudBlazor-5C2D91)
![RTI Connext DDS](https://img.shields.io/badge/RTI%20Connext%20DDS-7.3.1-0F6CBD)
![Deploy](https://img.shields.io/badge/deploy-Docker%20Compose%20%7C%20Kubernetes-2496ED)

## 주요 기능

- **메시지 모듈** — 빌드된 C# 모듈을 선택하며, 모듈 DLL과 정확히 대응하는 계약 XML을 `modules/`에 넣고 재시작하면 Signal Forge 재빌드 없이 추가·교체됩니다. DLL/XML 불일치나 모듈 이름 중복은 시작 실패로 처리됩니다.
- **토픽·QoS** — UI에서 이름, 메시지 타입, 발행/구독 방향, QoS 프로파일을 선택하고 외부 `qos_profiles.xml`을 재빌드 없이 수정합니다. 기존 세션은 생성 당시 설정을 유지하고 저장한 변경은 새 세션에 적용됩니다.
- **프로필** — `connection.json` 가져오기·내보내기, 버전별 프로필 저장(`data/dds-profiles.json`과 버전별 연결·QoS·계약 스냅샷), 여러 브라우저 동시 편집은 리비전으로 충돌을 감지합니다.
- **정직한 지연 표시** — RTI가 원본 발행 시각을 제공할 때만 지연을 표시하며, UI 이력은 세션당 최근 50건이지만 누적 개수는 모든 수신 이벤트를 반영합니다.
- **폐쇄망 배포** — Docker Compose(`deploy/compose.yaml`)와 오프라인 설치 스크립트가 있는 Kubernetes 번들(`k8s/`).

## 구조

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

## 빠른 시작

소스 빌드에는 이 저장소와 나란히 놓인(`legacy/` 기준 `../../DDSClient`) [DDSClient](https://github.com/saturnone1/DDSClient) 저장소와 빌드된 C# 모듈이 필요합니다(모듈 목록은 `DDS_Nuget/generated/BuiltModules.props`).

상용 RTI NuGet 패키지는 저장소에 없습니다. Docker 빌드를 포함해 처음 빌드하기 전에 본인의 RTI Connext DDS 7.3.1 설치본에서 복사하십시오(Linux는 `$NDDSHOME/lib/dotnet`). Git은 이 파일을 무시하며, 없으면 복원이 실패합니다.

```powershell
Copy-Item "C:\Program Files\rti_connext_dds-7.3.1\lib\dotnet\Rti.ConnextDds*.nupkg" rti\nupkg\
```

```powershell
dotnet build .\ASAP.csproj --configuration Release
dotnet run --project .\ASAP.csproj
docker build -f Dockerfile -t signal-forge:ddsclient ../..
```

Docker 빌드는 이 저장소의 체크아웃 폴더 이름이 `Signal-Forge`라고 가정합니다.

`DDSClientRoot`(DDSClient 위치), `DdsModuleSelectionFile`(모듈 목록)으로 재지정할 수 있고, `SIGNAL_FORGE_MODULE_DIRECTORY`는 실행 시 모듈을 추가·교체하며(같은 DLL 이름이면 외부 경로 우선) `DdsProfiles__StoragePath`는 프로필 저장 위치를 바꿉니다. RTI 라이선스는 `RTI_LICENSE_FILE`로 별도 제공하십시오. Kubernetes 에어갭 설치는 [`k8s/README.ko.md`](k8s/README.ko.md)를 참고하십시오.

통합 검사에는 유효한 RTI 라이선스와 Docker가 필요합니다.

```powershell
./eng/test-dds-integration.ps1 -Docker -RuntimeStress
```

## 요구 환경

- .NET 9 SDK, 형제 경로의 DDSClient, RTI Connext DDS 7.3.1 라이선스
- Docker(컨테이너 빌드·검사), k8s 번들은 `kubectl`이 있는 Linux Kubernetes 노드(TCP 5226 사용 가능)
- 모듈은 실행 코드를 포함하므로 신뢰하는 빌드 산출물만 배치하십시오. DLL 핫 리로드는 지원하지 않습니다.

## 라이선스

저장소에 라이선스 파일이 없어 기본적으로 모든 권리가 소유자에게 있습니다. RTI Connext DDS, MudBlazor 등 패키지는 각자의 라이선스를 따르며, 라이선스 파일·개인 키·실제 사용자 데이터는 소스 번들에 포함하지 않습니다.
