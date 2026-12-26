# Ferry

[English](README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · **한국어** · [Bahasa Melayu](README.ms.md)

**셀프 호스팅 운영 및 워크플로 플랫폼.** 호스트, 저장소, 빌드, 노드 워크플로, 애플리케이션 배포를 하나의 워크스페이스에서 관리합니다.

[![Build](https://github.com/7link-team/ferry/actions/workflows/build.yml/badge.svg)](https://github.com/7link-team/ferry/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/7link-team/ferry?include_prereleases)](https://github.com/7link-team/ferry/releases)

Docker 웹 서비스로 실행하거나 Windows, macOS, Linux용 데스크톱 앱으로 실행할 수 있습니다. Rust, React, TypeScript, Tauri로 만들어졌습니다.

[빠른 시작](#빠른-시작) · [기능](#기능) · [구성](#구성) · [개발](#개발) · [문서](#문서)

> Ferry는 현재 **알파 사전 릴리스** 단계입니다. 업그레이드 전에 데이터베이스, 데이터 디렉터리, 암호화 마스터 키를 백업하세요. 지원 범위와 호환성은 릴리스 노트와 문서를 기준으로 합니다.

## 기능

| 영역 | 기능 |
| --- | --- |
| 호스트 | Runner Agent 또는 SSH 접속, 그룹과 태그, 원격 터미널, 파일 전송, 리소스 모니터링 |
| 빌드 파이프라인 | GitHub Actions 형식, 시각적 폼과 고급 YAML 편집, 작업 의존성, 로그와 아티팩트 |
| 노드 워크플로 | 시각적 캔버스, 앱 및 통합 노드, 표현식, AI 및 파일 처리, 실행 뷰와 버전 기록 |
| 저장소와 코드 인사이트 | 코드 호스팅 인증, 저장소 이벤트와 알림, 커밋 통계, 작성자 별칭, 커밋 히트맵 |
| 배포 | Compose, Docker, systemd, Swarm으로 호스트 및 호스트 그룹에 배포, 변경 사항 미리보기, 이력, 롤백 지원 |
| 유지 관리 | 예약 작업, 알림 모니터링, 사전 및 타입 지정 구성, 템플릿, CSV / XLSX 가져오기 및 내보내기 |
| AI와 협업 | Agent 대화(CLI 또는 API 모델), 작업 항목 트리와 보드, 로드맵, 자신의 작업을 추적하고 사람에게 도움을 요청하는 Agent, 시맨틱 검색을 지원하는 지식 베이스, 파일 라이브러리 |
| 플랫폼 관리 | 워크스페이스 격리, 멤버와 역할, 자격 증명, 플랫폼 계정, 이메일 템플릿, 로그인 보호, 시스템 모니터링 |

영어, 중국어 간체, 중국어 번체, 일본어, 한국어, 말레이어를 지원하며, 여러 테마와 라이트/다크 모드, 시스템 설정 따르기 옵션을 제공합니다.

## 빠른 시작

### 명령 한 줄로 Docker 배포

Compose v2.20 이상이 포함된 Docker가 필요합니다. Linux, macOS 또는 Windows WSL / Git Bash에서 실행하세요.

```sh
curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh
```

스크립트는 `ferry/` 배포 디렉터리를 만들고 **Ferry + PostgreSQL + NATS JetStream + Redis**를 시작하며, 최신 릴리스로 버전을 고정하고 무작위 시크릿을 생성합니다. 상태 확인을 통과하면 설정 토큰을 출력합니다.

**http://localhost:4290** 에 접속한 뒤 토큰으로 첫 번째 플랫폼 최고 관리자를 생성하세요. **기본 계정이나 비밀번호는 없습니다.**

도메인, HTTPS, MySQL, 백업, 업그레이드는 [Compose 배포 가이드](docs/guides/compose-quickstart.md)를 참고하세요.

### 경량 단일 호스트 배포

단일 서비스로 실행하려면 이 저장소의 Compose 파일을 사용하세요. 기본적으로 SQLite와 로컬 파일 저장소를 사용합니다.

```sh
git clone https://github.com/7link-team/ferry.git
cd ferry
docker compose up -d
docker compose exec ferry cat /data/setup-token
```

**http://localhost:4290** 에 접속해 설정을 마치세요. 데이터는 `ferry-data` 볼륨에 저장되며, 단일 호스트 기본 기능에는 Redis와 NATS가 필요하지 않습니다.

### 데스크톱 앱

[Releases](https://github.com/7link-team/ferry/releases)에서 사용 중인 플랫폼용 설치 파일을 다운로드하세요. 데스크톱 앱은 내장 서버를 시작하거나 원격 Ferry 서버에 연결할 수 있습니다.

### 첫 번째 호스트 연결

워크스페이스를 만든 다음 호스트 페이지에서 **Runner Agent** 또는 **SSH**를 선택하세요. 인터페이스가 시스템 서비스용 또는 현재 사용자용 Runner 설치 명령을 생성해 줍니다. 터미널과 작업은 연결한 계정의 권한으로 실행됩니다.

## 구성

| 설정 | 기본값 / 용도 |
| --- | --- |
| `FERRY_DATA_DIR` | 데이터 디렉터리. 컨테이너에서는 `/data` |
| `FERRY_DATABASE_URL` | 비워 두면 SQLite 사용. MySQL 8+ 및 PostgreSQL도 지원 |
| `FERRY_MASTER_KEY` | 64자리 16진수 암호화 마스터 키. 설정하지 않으면 데이터 디렉터리에 `master.key`를 생성해 재사용 |
| `FERRY_MASTER_KEY_PREVIOUS` | 선택 사항. 쉼표로 구분한 이전 마스터 키 목록으로, 키 교체 전에 기록된 값을 복호화하는 데만 사용. 형식이 잘못되면 시작에 실패 |
| 플랫폼 설정 → 접속 URL | 선택 사항. 기본 공개 URL과 미리보기 루트 도메인. 콘솔은 접근 가능한 모든 IP나 도메인을 허용하지만 로그인과 권한은 여전히 필요 |
| `FERRY_TRUSTED_PROXIES` | 신뢰할 프록시 CIDR. 로그인 IP 등의 기록에 전달 헤더를 신뢰할지 결정 |
| `FERRY_GEOIP_URL_<NAME>` | 공개 주소에 연결할 수 없을 때 사용할 IP 위치 데이터베이스의 자체 다운로드 주소. `<NAME>`은 `DBIP`, `IP2REGION_V4`, `IP2REGION_V6`, `GEOLITE2`, `IP2LOCATION`이며 압축 형식은 제공자와 같아야 합니다 |
| `FERRY_REDIS_URL` | 선택 사항. Redis 연결로, 시스템 모니터링에 표시 |
| `FERRY_NATS_URL` | 다중 인스턴스 노드 통신에 사용하는 선택적 NATS JetStream 주소 목록입니다. 주소는 쉼표로 구분하며 모두 `nats://` 또는 모두 `tls://`를 사용하고 인증 정보도 같아야 합니다. 비밀번호의 쉼표는 `%2C`로 인코딩합니다. |
| `FERRY_NATS_CA_FILE` | 시스템 신뢰 루트에 추가하는 선택적 PEM CA 인증서 번들입니다. 자동으로 발견된 서버를 포함한 전체 연결에 TLS가 필요합니다. |
| `FERRY_NATS_CERT_FILE` | 상호 TLS용 선택적 PEM 클라이언트 인증서 체인입니다. `FERRY_NATS_KEY_FILE`과 함께 설정합니다. |
| `FERRY_NATS_KEY_FILE` | 클라이언트 인증서의 PEM 개인 키입니다. `FERRY_NATS_CERT_FILE`과 함께 설정합니다. |
| `FERRY_DRAIN_SECONDS` | 기본값 `0`. 중지 신호를 받은 뒤 로드 밸런서가 트래픽을 옮기는 동안 서비스를 계속하는 시간(초). 이 동안 `/api/ready`는 503을 반환하고 새 백그라운드 작업을 시작하지 않습니다. 컨테이너 중지 유예 시간은 이 값, 실행 중인 작업의 마무리 시간, 20초의 합보다 길어야 합니다 |

파일 저장소는 플랫폼 설정에서 **로컬 파일(단일 호스트)** 또는 **S3(단일 호스트 또는 클러스터)** 중에서 선택합니다. 다중 인스턴스 배포에는 공유 PostgreSQL 또는 MySQL 데이터베이스, 동일한 마스터 키와 클러스터 네임스페이스, 인스턴스별 개별 데이터 디렉터리, NATS JetStream, 공유 파일 저장소가 필요합니다. SQLite 파일을 여러 머신에서 공유하지 마세요. 리버스 프록시는 WebSocket을 지원해야 합니다.

자격 증명은 서버에 암호화되어 저장됩니다. **마스터 키를 잃어버리면 데이터베이스에 저장된 자격 증명을 복호화할 수 없습니다.** 백업 및 마이그레이션 시 마스터 키도 함께 보관하세요. OAuth 앱, 이메일, 로그인 인증, 저장소는 인터페이스에서 구성합니다.

## 호환성

- **빌드와 노드 워크플로**: Actions, n8n 등의 도구에서 영감을 받았지만, 모든 서드파티 Action, n8n 노드, ComfyUI 플러그인의 동작을 보장하지는 않습니다. [워크플로 확장 예제](examples/workflow-extensions/README.md)를 참고하세요.
- **표현식 샌드박스**: Windows와 Linux에서 지원됩니다. Linux에서는 격리 기능이 정상 동작해야 하며, 비특권 사용자 네임스페이스를 금지한 환경에서는 표현식 실행이 거부됩니다. macOS에서는 아직 샌드박스 표현식을 지원하지 않습니다.
- **호스트 실행**: Windows는 호스트 모드 Actions 작업을 지원하며, 컨테이너 이미지 작업에는 Linux가 필요합니다. 사용 가능한 도구와 권한은 대상 호스트에 설치된 항목에 따라 달라집니다.
- **배포**: Compose, Docker, systemd, Swarm을 사용할 수 있으며 Kubernetes / Helm은 아직 지원하지 않습니다. 롤백은 플랫폼이 보관하는 구성과 아티팩트를 복원할 뿐 애플리케이션 볼륨 데이터는 복원하지 않습니다. 애플리케이션 레코드를 삭제해도 원격 서비스는 중지되지 않습니다.

## 개발

안정(stable) 버전 Rust, Node.js 24, npm이 필요합니다. 먼저 웹 에셋을 빌드한 다음 내장 서버를 시작하세요.

```sh
npm ci
npm run build
cargo build -p ferry-sandbox
cargo run -p ferry-server
```

서버는 기본적으로 `127.0.0.1:4290`에서 수신합니다. 다른 터미널에서 프런트엔드 개발 서버를 시작하세요.

```sh
npm run dev
```

**http://localhost:5173** 에 접속하면 `/api` 요청은 `4290`으로 프록시됩니다. 검사를 실행하세요.

```sh
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace
npm run typecheck
npm test
```

| 디렉터리 | 내용 |
| --- | --- |
| `src/app` | 페이지 구성, 라우팅, 리소스 등록 |
| `src/features` | 호스트, 워크플로, 저장소, 배포 등 기능 모듈 |
| `src/shared` | 공용 UI, 폼, 테이블, API, 테마, 언어 |
| `crates/server` | HTTP 서버, 데이터베이스, 마이그레이션, 내장 웹 에셋 |
| `crates/runner` | 호스트 에이전트와 작업 실행 |
| `crates/protocol` | 서버와 Runner가 공유하는 프로토콜 |
| `crates/sandbox` | 격리된 표현식 프로세스 |
| `desktop` | Tauri 데스크톱 앱 |

프런트엔드 의존성은 `app → features → shared` 방향으로 흐릅니다. 데스크톱 패키징, Runner 수명 주기, 다중 데이터베이스 검수는 아래 문서를 참고하세요.

## 문서

[문서 색인](docs/README.md)에서 분류, 버전, 업데이트 날짜를 확인할 수 있습니다. 상당수 문서 본문은 아직 중국어로 작성되어 있습니다.

- [제품 및 기술 설계](docs/architecture/platform-product-and-technical-design.md)
- [Compose 배포, HTTPS, 백업 및 업그레이드](docs/guides/compose-quickstart.md)
- [저장소 연결과 인증](docs/guides/repository-connections.md)
- [배포와 데이터 가져오기 / 내보내기](docs/guides/deployments-and-transfers.md)
- [워크플로 기능 매트릭스](docs/reference/workflow-capability-matrix.md) · [워크플로 플랫폼 설계](docs/architecture/workflow-platform-v3.md)
- [워크플로 확장 예제](examples/workflow-extensions/README.md)
- [Runner 설치, 운영 및 업그레이드](docs/plans/t16-runner-lifecycle.md)
- [데스크톱 앱 업데이트](docs/plans/t17-desktop-unattended-updates.md)
- [구현 및 검수 기록](docs/archive/implementation/t12-product-completion.md)

## 라이선스

Ferry는 [PolyForm Noncommercial License 1.0.0](LICENSE.md)에 따라 제공됩니다. 비상업적 목적으로만 사용, 수정, 배포할 수 있습니다(개인 사용, 학습 및 연구, 자선 단체·교육 기관·공공 연구 기관·정부 기관의 사용). 상업적 사용에는 별도의 상업 라이선스가 필요하므로 [Issues](https://github.com/7link-team/ferry/issues)를 통해 메인테이너에게 문의하세요.

## 피드백 및 기여

문제 신고나 아이디어 제안은 [Issues](https://github.com/7link-team/ferry/issues)를 이용해 주세요. 버전, 운영 체제, 배포 방식, 재현 단계, 민감 정보를 가린 로그를 함께 적어 주시고, 코드를 제출하기 전에 관련 검사를 실행해 주세요.
