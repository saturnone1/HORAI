# Signal Forge

DDS · MAK RTI(HLA) · TCP · UDP 통신을 하나의 도구에서 다루기 위한 **Rust 재작성**(진행 중, 1단계).
Connext는 C API만 사용하며, 토픽·타입·QoS는 XML만으로 정의합니다(코드 생성 없음).

- 설계·결정 사항: [`docs/02-design.md`](docs/02-design.md)
- 기존 구현 분석·동등성 체크리스트: [`docs/01-legacy-analysis.md`](docs/01-legacy-analysis.md)
- 기존 .NET/Blazor 구현(동결): [`legacy/`](legacy/README.md)

## 현재 상태

| 항목 | 상태 |
|---|---|
| `sf-core` (trait, 봉투, 프레이밍/코덱) | 동작, 단위 테스트 |
| `sf-tcp` (client/server) | 동작, 통합 테스트(루프백) |
| `sf-udp` (유니캐스트/멀티캐스트) | 동작, 루프백 테스트. 멀티캐스트는 `--ignored` 별도 |
| `sf-dds` (Connext, XML만) | `--features connext`에서 pub/sub 1건 검증. SDK 없으면 "미지원" 오류 |
| MAK RTI(HLA) | **미구현** (SDK 미설치, 설계만) |
| UI | **미구현** (기술 선택 대기) |

## 빌드·테스트 (SDK 불필요)

```sh
cargo test --workspace
cargo test -p sf-udp -- --ignored   # 멀티캐스트: 네트워크 환경에 따라 실패 가능
```

## Connext 연동 (선택, 로컬에 RTI Connext가 설치된 경우)

상용 SDK는 이 저장소에 포함되지 않습니다. 설치 경로를 **해당 명령에만** 지정하세요(시스템 환경 변수 변경 불필요).

```powershell
$env:NDDSHOME = 'C:\path\to\rti_connext_dds-7.x'
$env:PATH = "$env:NDDSHOME\lib\x64Win64VS2017;$env:PATH"
cargo test -p sf-dds --features connext
```

C 컴파일러(Windows: MSVC)가 필요하며, 라이선스는 RTI 설치본의 것을 사용합니다.

## 라이선스 주의

RTI Connext·MAK RTI의 헤더, 라이브러리, nupkg, 라이선스 파일은 커밋하지 않습니다(`.gitignore` 참고).
