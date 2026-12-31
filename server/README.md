# stock-portfolio 서버

포트폴리오 데이터를 저장하고 계산하는 Rust 서버입니다. 실행 파일 하나가 다음을 모두 제공합니다.

- React 대시보드 정적 파일 (`/`)
- 읽기 전용 GraphQL API (`/api/graphql`) — [docs/graphql.md](../docs/graphql.md)
- MCP 서버 (HTTP `/mcp`, stdio `mcp` 명령) — [docs/mcp.md](../docs/mcp.md)

프로젝트 전체 소개, 데이터 규칙(상태값·경고 규칙)은 [루트 README](../README.md)에 있습니다.

- [1. 기술 스택](#1-기술-스택)
- [2. 빌드와 실행](#2-빌드와-실행)
- [3. CLI](#3-cli)
- [4. 설정](#4-설정)
- [5. 코드 구조](#5-코드-구조)
- [6. 데이터베이스 스키마](#6-데이터베이스-스키마)
- [7. 연결과 트랜잭션](#7-연결과-트랜잭션)
- [8. 스키마 변경 (마이그레이션)](#8-스키마-변경-마이그레이션)
- [9. 운영](#9-운영)
- [10. 점검](#10-점검)

## 1. 기술 스택

| 영역 | 사용 | 비고 |
|---|---|---|
| 언어 | Rust, edition 2024 | **Rust 1.88 이상** (let-chain 사용). 개발 환경 1.95 |
| 웹 서버 | Rocket 0.5.2 | 라우팅, 설정(figment), 정적 파일 |
| ORM | SeaORM 2.0.4 | `sqlx-sqlite` 및 `sqlx-mysql` 백엔드. SQLite 3.54는 번들되어 시스템 SQLite와 무관 |
| GraphQL | async-graphql 7.2 + async-graphql-rocket | Query만 사용 |
| MCP | 직접 구현 | JSON-RPC 2.0, 도구와 프롬프트 제공 ([이유](../docs/mcp.md#8-구현-메모)) |
| 비동기 | tokio (Rocket 런타임) | stdio 입출력도 tokio 사용 |
| 기타 | anyhow, serde / serde_json, chrono | chrono는 UTC 타임스탬프 생성과 날짜 검증용 |

## 2. 빌드와 실행

**모든 서버 명령은 이 디렉터리(`server/`)에서 실행합니다.** 설정의 상대 경로(`data/portfolio.db`, `../web/dist`)가
실행 위치를 기준으로 풀리기 때문입니다([4.3](#43-경로-해석-주의)).

```bash
# 처음 한 번
(cd ../web && npm install && npm run build)   # 대시보드 빌드 → ../web/dist
cargo run -- seed                             # 예제 데이터로 DB 생성 → data/portfolio.db

# 서버 실행 → http://127.0.0.1:8000
cargo run

# 배포용 빌드 → target/release/stock-portfolio
cargo build --release
```

서버를 시작하면 표준 에러에 다음과 같은 안내가 나옵니다.

```
[db] data/portfolio.db
```

DB 파일이 없으면 새로 만들고 스키마를 적용합니다. 종목이 하나도 없으면 `seed` 명령을 안내하는 줄이 추가로 나옵니다.

## 3. CLI

```
stock-portfolio [명령] [옵션]
```

| 명령 | 동작 | 출력 |
|---|---|---|
| `serve` (생략 시 기본) | 웹 대시보드 + GraphQL + MCP(HTTP) 서버 실행 | Rocket 로그는 stdout, 앱 로그는 stderr |
| `mcp` | MCP stdio 서버 실행. stdin이 닫히면 종료 | stdout에는 MCP 메시지만, 로그는 stderr |
| `seed` | 예제 문서(2026-11-06 기준) 데이터 입력. **데이터가 있으면 거부** | 완료 메시지(종목 수) |
| `seed --force` | 종목·계좌·섹터·그룹·변경 이력·추가 자산군·추가 환율을 지우고 다시 입력 | 같음 |
| `import <path..>` | 증권사 잔고 파일(.xlsx, .xls, .csv) 또는 디렉터리에서 보유종목 가져오기 (동일 계좌 완전 덮어쓰기) | 계좌별 가져오기 결과 요약 |
| `schema` | GraphQL 스키마(SDL) 출력. DB에 접근하지 않음 | SDL |
| `help`, `-h`, `--help` | 사용법 출력 | 사용법 |

| 옵션 | 설명 |
|---|---|
| `--db <path>` | SQLite 파일 경로 또는 MySQL URL. `database_path` 설정보다 우선 |
| `--family-read` | `mcp --user <email>`에서 가족 전체 수량·요약 조회 허용 |
| `--user <email>` | `mcp`, `seed`, `import`에 사용할 원장의 로그인 이메일. 생략하면 기본 원장 |
| `--force` | `seed`에서 기존 데이터를 덮어씀 |
| `--account <num>` | `import` 시 파일 내 계좌번호가 없거나 강제 지정할 계좌번호 |
| `--company <name>` | `import` 시 파일 내 증권사명이 없거나 강제 지정할 증권사명 |

- 성공하면 종료 코드 `0`, 실패하면 `오류: ...`를 stderr에 쓰고 `1`로 끝납니다.
- 알 수 없는 명령·옵션, 인자 개수 초과도 오류(`1`)입니다.
- `seed --force`는 설정(`settings`)의 제목·날짜·한도 규칙·전략 메모도 예제 값으로 되돌리고, SQLite에서는 선택한 원장의 id 번호도 1부터 다시 시작합니다.

## 4. 설정

### 4.1 설정 소스와 우선순위

설정은 Rocket의 figment로 읽으며, 아래쪽이 위쪽을 덮어씁니다.

1. 코드 기본값 (아래 표의 '기본값')
2. [`Rocket.toml`](Rocket.toml)의 `[default]` → 현재 프로필 섹션(`[debug]` 또는 `[release]`)
3. 환경 변수 `ROCKET_<키 대문자>` (예: `ROCKET_PORT=9000`)
4. CLI `--db` (`database_path`만)

- **프로필**: debug 빌드(`cargo run`)는 `debug`, release 빌드는 `release`. `ROCKET_PROFILE`로 바꿀 수 있습니다.
- **설정 파일 위치**: `ROCKET_CONFIG`로 지정할 수 있고, 기본값 `Rocket.toml`은 현재 디렉터리부터 상위 디렉터리로 올라가며 처음 찾은 파일을 씁니다.

### 4.2 설정 키

| 키 | 기본값 | 설명 |
|---|---|---|
| `address` | `127.0.0.1` | 바인드 주소. 외부에 열려면 `0.0.0.0` ([9.4](#94-외부-노출과-배포)) |
| `port` | `8000` | 포트 |
| `log_level` | debug `normal`, release `critical` | Rocket 로그 수준: `off` · `critical` · `normal` · `debug` |
| `database_path` | `data/portfolio.db` | SQLite 파일 경로 또는 `mysql://USER:PASSWORD@HOST:3306/stock` |
| `mysql_key_dir` | `data` | MySQL 사용 시 연동 암호화 키와 증권사 세션을 보관하는 로컬 디렉터리 |
| `static_dir` | `../web/dist` | 대시보드 빌드 결과물. `index.html`이 없으면 안내 페이지를 대신 보여 줌 |
| `xlsx_path_import_token` | 없음 | 서버 로컬 파일 임포트에만 쓰는 운영자 토큰 (`ROCKET_XLSX_PATH_IMPORT_TOKEN`) |
| `mcp_allowed_origins` | `[]` | localhost 외에 `/mcp` 호출을 허용할 브라우저 Origin (`ROCKET_MCP_ALLOWED_ORIGINS='["https://..."]'`) |
| `mcp_oauth_redirect_uris` | `[]` | 추가 MCP OAuth 클라이언트에 허용할 콜백 URL. ChatGPT 콜백은 기본 허용 |
| `mcp_oauth_allow_dynamic_redirects` | `false` | DCR에서 HTTPS 및 루프백 HTTP 콜백을 동적으로 허용 (`ROCKET_MCP_OAUTH_ALLOW_DYNAMIC_REDIRECTS`) |
| `google_client_id`, `google_client_secret` | 없음 | Google OAuth 웹 클라이언트 인증 정보 |
| `public_url` | `http://localhost:8000` | 브라우저에서 접근하는 서비스의 Origin. 승인 리디렉션 URI는 여기에 `/api/auth/google/callback`을 붙인 주소 |
| `legacy_owner_email` | 없음 | 기존 원장을 사용할 Google 계정 이메일. 이 사용자의 첫 로그인 전에 설정 |
| `system_admin_email` | 없음 | 공통 종목과 별칭을 관리하는 Google 계정 하나. 미설정 시 누구에게도 부여하지 않음 |

웹 API는 Google 로그인으로 발급된 `portfolio_session` 쿠키를 확인합니다. CLI에서 호출할 때는 로그인 세션 쿠키를 함께 전달합니다. `X-Portfolio-View`로 `combined` 또는 `personal`을 지정합니다. 생략하면 모든 계정이 `personal`을 사용하고 잘못된 헤더 값은 `400`을 반환합니다. `combined`는 현재 가족의 잔고와 계좌를 포함하며, 분류·목표·한도는 로그인한 사람의 원장에서 가져옵니다. 두 범위 모두 변경은 자기 원장에만 적용됩니다. 서버 파일 경로를 읽는 HTTP 임포트에는 추가로 `xlsx_path_import_token`을 Bearer 토큰으로 전달해야 합니다.

인증·Origin 검사의 자세한 동작은 [docs/mcp.md 3.2](../docs/mcp.md#32-인증과-origin-검사)를 보세요.

MySQL은 8.0.16 이상을 지원합니다. DB 준비, 이관에 필요한 권한, 백업 범위는 [Kubernetes DB 설정](../k8s/README.md#db-선택-및-기존-배포-업데이트)을 참조하세요. MySQL 스키마는 `migrations/mysql/`에서 관리합니다. 통합 테스트는 빈 테스트 전용 DB의 URL을 `STOCK_TEST_MYSQL_URL`에 지정하고 `cargo test mysql_family_and_tokens -- --ignored`로 실행합니다.

### 외부 API 연동

연동 설정과 API 키는 원장별로 저장합니다. 환율은 한국수출입은행·하나은행·KB증권·토스증권 API로 조회합니다. 현재가와 보유종목은 KB증권·한국투자증권·키움증권·토스증권·LS증권 API로 조회합니다. 처음에는 두 항목 모두 **조회 안 함**이며 보유종목 조회는 증권사 연결에서 별도로 켤 수 있습니다.

| 조회 주기 | 한국 시간 기준 |
|---|---|
| 12시간 | 매일 00:00, 12:00 |
| 1일(기본값) | 매일 00:00 |
| 7일 | 월요일 00:00 |

서버에서 실행하며, 시작 시점에 이번 주기의 예약 조회가 밀려 있으면 한 번 실행합니다. **Sync**는 현재 예약과 별도로 조회를 시작합니다. 연동 탭에서 마지막 실행 결과와 공급자별 오류를 확인할 수 있습니다.

자동 조회는 같은 시점에 예약이 도래한 원장을 한 회차로 묶습니다. 먼저 원장별로 계좌 보유종목과 현재가를 반영합니다. 이어서 환율 조회를 켜고 인증 정보를 등록한 원장 중 하나를 무작위로 선택합니다. 조회가 실패하거나 원장에 필요한 통화가 응답에 빠진 경우 다음 공급자에서 보완합니다. 받은 환율은 그 회차에 환율 조회를 켠 원장에 적용하고, 환율을 기다리는 계좌는 받은 잔고 응답으로 다시 반영합니다.

현재가 조회를 켠 원장의 관심종목과 이번 회차에서 가격 갱신이 빠진 보유분에는 확보한 시세를 먼저 재사용합니다. 남은 종목은 현재가 조회를 켠 원장의 API 연결을 무작위 순서로 사용해 조회합니다. 확인한 시세는 해당 종목을 등록한 원장에 함께 적용합니다. 수동 **Sync**는 해당 원장의 설정으로 환율, 보유종목, 티커가 등록된 종목 시세를 조회합니다.

서버는 자동 조회 결과를 저장할 때 해당 원장의 회차를 완료로 기록합니다. 서버가 도중에 중단되면 실행권이 해제되거나 만료된 뒤 완료 기록이 없는 원장을 다시 처리합니다.

- **한국수출입은행**은 화면에 등록한 인증키로 매매기준율을 조회합니다. 당일 고시 전이나 휴일에는 이전 고시일을 조회합니다. `JPY(100)`처럼 묶음 단위로 표시되는 환율은 1단위당 원화로 변환합니다. [한국수출입은행 환율 정보](https://www.data.go.kr/data/3068846/openapi.do)
- **하나은행**은 승인받은 호출 명세를 서버에 지정하고 화면에 발급받은 API Key를 저장합니다. 아래 서버 설정 예를 참조하세요. [하나은행 환율정보조회](https://apiportal.hanabank.com/dev/api/api/a204c224-3240-45ed-8ae2-9c844ec15a12)
- **KB증권**은 설정 → 연동 → API 연결 → KB증권에서 Open API 키를 등록합니다. 국내·해외 보유종목은 인증된 계좌를 조회합니다. 잔고 API는 요청과 응답에 계좌번호가 없으며, 공개 명세에는 연결 가능한 계좌를 열거하는 API가 없습니다. 보유종목을 원장에 반영하려면 키에 연결된 계좌를 원장에 등록하고 같은 계좌번호를 연동 설정에 저장하세요. 키를 교체한 뒤에는 계좌번호를 다시 저장하세요. [KB Open API 문서](https://openapi.kbsec.com/apidoc_b2c)
- **한국투자증권**은 실전계좌용 App Key와 App Secret으로 국내·해외 현재가와 잔고를 조회합니다. 보유종목 조회를 켜려면 계좌번호 앞 8자리와 상품코드 2자리를 입력하고, 원장에 한국투자증권 계좌번호 10자리를 등록하세요. 국내·해외 잔고는 성공한 시장만 반영하며 예수금은 원장 값을 유지합니다. [한국투자증권 공식 API 예제](https://github.com/koreainvestment/open-trading-api)
- **키움증권**은 설정 → 연동 → API 연결 → 키움증권에서 실전계좌용 App Key와 App Secret을 저장합니다. 키움증권에 API 호출 서버의 외부 공인 IP를 등록하세요. 보유종목 조회를 켜려면 키에 연결된 10자리 계좌번호를 연동 설정과 원장에 등록하세요. 국내 KRX와 미국주식의 현재가와 잔고를 조회하며, 잔고는 조회에 성공한 시장만 반영합니다. 예수금과 조회 범위 밖의 시장은 기존 원장 값을 유지합니다. [키움증권 서비스 안내](https://openapi.kiwoom.com/intro/serviceInfo) · [REST API 가이드](https://openapi.kiwoom.com/guide/apiguide?dummyVal=0)
- **토스증권**은 WTS의 설정 → Open API에서 Client ID와 Client Secret을 발급받고 API 호출 서버의 공인 IP를 허용 목록에 등록합니다. 앱의 설정 → 연동 → API 연결에 자격증명을 저장하세요. 보유종목 조회를 켜려면 API에서 조회 가능한 토스증권 종합매매 계좌번호를 앱의 연동 설정과 원장에 등록하세요. 국내·미국주식의 잔고와 현재가를 조회하며, 환율 조회는 USD/KRW 매매기준율을 갱신합니다. [토스증권 Open API 가이드](https://developers.tossinvest.com/docs#description/introduction)
- **LS증권**은 설정 → 연동 → API 연결 → LS증권에서 개인 실전계좌용 App Key와 App Secret을 저장합니다. 보유종목 조회를 켜려면 같은 계좌번호를 연동 설정과 원장에 등록하세요. 국내·미국주식의 잔고와 현재가를 조회하며 미국주식 잔고에는 소수점 보유분도 포함됩니다. 미국 잔고의 계좌번호가 가려져 있으면 같은 키로 국내 잔고에서 계좌를 확인한 뒤 반영합니다. [LS증권 Open API 가이드](https://openapi.ls-sec.co.kr/apiservice)


KB 보유종목은 API 키와 연결된 계좌를 확인한 뒤 계좌별 트랜잭션으로 반영합니다. 주식 잔고는 KB가 확인한 빈 잔고까지 반영하며 예수금과 별도 금융상품은 기존 원장 값을 사용합니다. 해외 보유종목을 가져오려면 원장에 거래 통화의 환율이 있어야 합니다. 현재가 조회는 종목의 티커를 사용하며, 해외 티커는 `7974.T`, `0700.HK`, `NVDA`, `VTI.AMX` 등의 형식을 지원합니다. 현재가는 거래 통화가 일치하고 수량이 있는 보유분을 재평가합니다.

Kubernetes에서는 [내부 API 조회 워커](../k8s/README.md#api-조회-워커)가 연동 키를 복호화하고 HTTPS 조회를 수행합니다. 서버 바이너리를 로컬에서 실행할 때는 공개키와 워커 URL 설정을 생략하면 서버가 직접 API를 호출하며, 해당 환경에서 생성한 대칭키로 자격증명을 보관합니다.

#### 하나은행 승인 명세 지정

`STOCK_HANA_FX_SPEC`에 실제 호출 프로세스(워커 모드에서는 `integration-api`)에서만 읽을 수 있는 JSON 파일 경로를 지정합니다. 아래 값은 매핑 형식 예시입니다. 실제 HTTPS 주소, 인증 헤더 및 응답 필드는 승인받은 명세의 값으로 바꿉니다. 선택적으로 `"post": true`, 고정 요청 `headers`, JSON `body`, 응답 성공 코드 검사 `success`를 지정할 수 있습니다. `rows`, `currency`, `rate`는 각각 JSON Pointer이며 `units`는 고시 환율이 나타내는 통화 단위 수입니다.

```json
{
  "url": "https://example.invalid/approved-fx-endpoint",
  "key_header": "x-api-key",
  "rows": "/data/rates",
  "currency": "/currencyCode",
  "rate": "/baseRate",
  "units": { "JPY": 100 },
  "success": { "pointer": "/resultCode", "equals": "0000" }
}
```


### 섹터 비교 자료

섹터 상세와 ETF 검색은 증권사 연동 키 없이 아래 공개 자료를 HTTPS로 조회합니다. 서버 프로세스는 공개 자료만 재사용합니다. 원장별 비교 비중은 현재 원장의 스냅샷에서 매번 계산합니다.

| 자료 | 출처와 재사용 시간 |
|---|---|
| 국내·미국 ETF 명부 | [네이버 증권 ETF 목록](https://finance.naver.com/api/sise/etfItemList.nhn)과 [Nasdaq Trader 종목 명부](https://www.nasdaqtrader.com/trader.aspx?id=symboldirdefs). 6시간, 일부 시장 실패 시 1분 |
| 원화 시가총액 | `polling.finance.naver.com`의 국내·해외 종목 시세. 15분, 시총 미제공 시 1분 |
| ETF 편입 비중 | SOXX·ICLN·IVV는 [iShares](https://www.ishares.com/us/products/etf-investments) 공개 CSV, 그 밖의 상장 상품은 네이버 증권의 상위 구성종목. 미국 Roundhill ETF의 비중을 받지 못하면 [운용사 공개 CSV](../docs/APIS.md#nasdaq-trader와-운용사-보유내역)를 조회합니다. 비중이 있는 결과는 웹에서 30분, MCP 비교는 호출할 때마다 조회 |

명부 검색어는 서버에서 처리합니다. 시총·편입 비중 조회 시 해당 종목코드나 ETF 식별자가 외부로 전송됩니다. 계좌, 수량, 평가액, 섹터 설명, 증권사 인증 정보는 전송하지 않습니다. 외부 자료 요청은 원장 트랜잭션 밖에서 수행합니다.

상품에 따라 편입 비중·기준일이 없거나 외부 서비스가 응답하지 않을 수 있습니다. 확인한 ETF는 기업 시총 비교에서 제외합니다. 국내 명부를 읽지 못하면 펀드 규모가 시총에 섞이지 않도록 국내 비교를 보류합니다. 상세 계산은 [GraphQL 섹터 비교](../docs/graphql.md#sectormarketcaps)를 참고하세요.

### 4.3 경로 해석 주의

`Rocket.toml`은 상위 디렉터리까지 찾아 올라가지만, **그 안의 상대 경로는 `Rocket.toml` 위치가 아니라 실행 위치 기준**입니다.
예를 들어 `server/src`에서 실행하면 `server/Rocket.toml`을 찾고도 DB는 `server/src/data/portfolio.db`에 **새로** 만들어집니다.
다른 위치에서 실행하거나 클라이언트가 프로세스를 띄우는 경우(stdio MCP)에는 절대 경로를 주세요.

```bash
./target/release/stock-portfolio --db /절대경로/portfolio.db                       # serve
ROCKET_STATIC_DIR=/절대경로/web/dist ./target/release/stock-portfolio --db ...   # 정적 파일 경로까지
```

## 5. 코드 구조

### 5.1 모듈

```mermaid
flowchart LR
    browser["브라우저<br/>React 대시보드"]
    client["MCP 클라이언트<br/>Claude Code·Desktop"]
    subgraph proc["stock-portfolio 프로세스"]
        web["web.rs<br/>Rocket 라우트·MCP 인증"]
        gql["graphql.rs<br/>Query (읽기 전용)"]
        mcp["mcp.rs<br/>JSON-RPC·기본 HTTP 도구 20개"]
        summary["summary.rs<br/>비중·상태·경고 계산"]
        ops["ops.rs<br/>쓰기 작업·검증·트랜잭션"]
        model["model.rs<br/>도메인 타입·전체 로딩"]
        entity["entity/*<br/>SeaORM 엔티티"]
        db["db.rs<br/>연결·마이그레이션"]
    end
    sqlite[("SQLite<br/>data/portfolio.db")]
    static[("web/dist<br/>정적 파일")]

    browser -->|"POST /api/graphql"| web
    browser -->|"GET /"| web
    client -->|"POST /mcp"| web
    client -.->|"stdio (mcp 명령)"| mcp
    web --> gql
    web --> mcp
    web --> static
    gql --> summary
    mcp --> summary
    mcp --> ops
    gql --> ops
    summary --> model
    ops --> model
    model --> entity
    ops --> entity
    entity --> sqlite
    db --> sqlite
```

| 파일 | 역할 |
|---|---|
| [src/main.rs](src/main.rs) | CLI 파싱, 설정 로드, 명령 실행 (`#[rocket::main]`) |
| [src/db.rs](src/db.rs) | SQLite·MySQL 연결과 버전별 마이그레이션. [종목 이관](src/db/stock_master.rs) 포함 |
| [src/entity/](src/entity/) | 원장 테이블의 SeaORM 엔티티 (`DeriveEntityModel`) |
| [src/stock_catalog.rs](src/stock_catalog.rs) | 공통 종목과 별칭 저장·조회, 원장별 원본과 대표 종목 연결 |
| [src/stock_mappings.rs](src/stock_mappings.rs) · [src/stock_listings.rs](src/stock_listings.rs) | 계좌별 관측과 개인 정정 이력, 상장 시장·코드의 변경 및 원본 보존 |
| [src/xlsx_import/identity.rs](src/xlsx_import/identity.rs) · [preview.rs](src/xlsx_import/preview.rs) | 계좌별 식별, 변경안과 중복 확인, 미리보기 검증 |
| [src/web/stock_admin/](src/web/stock_admin/) · [src/stock_review.rs](src/stock_review.rs) | 개인 정정·재검사, 공통 관리, 미확인 관심종목 후보 |
| [src/model.rs](src/model.rs) | 도메인 타입(`Settings`, `Sector` 등, GraphQL 타입 겸용)과 엔티티 변환, 테이블별 로딩, `load_portfolio` |
| [src/summary.rs](src/summary.rs) | `compute(&Portfolio) -> Summary` — 비중·목표 금액·상태·경고 계산. **DB 접근이 없는 순수 함수** |
| [src/ops.rs](src/ops.rs) | 쓰기 작업 전부(입력 구조체, 검증, 트랜잭션), `Strategy` 조회 |
| [src/graphql.rs](src/graphql.rs) | GraphQL `Query` 루트, 스키마 생성, SDL 출력 |
| [src/mcp.rs](src/mcp.rs) | MCP JSON-RPC 처리, 도구 실행, [투자 전략 설정과 섹터 ETF 탐색 프롬프트](src/mcp/prompts.rs), stdio 루프 |
| [src/research.rs](src/research.rs)와 [src/research/](src/research/) | 종목코드·거래소 대조, 시가총액과 ETF 명부·구성종목 조회, 비중 비교 |
| [src/family.rs](src/family.rs) | 개인 원장 선택과 요청 시점의 가족 구성원·잔고 합산 |
| [src/strategy_templates.rs](src/strategy_templates.rs) | 명시적으로 공유한 전략의 목록, 공유·중단, 개인 원장으로 복사 |
| [src/web.rs](src/web.rs) | 앱 설정(`AppConfig`), 라우트, MCP 인증 가드(`McpAccess`), Rocket 조립 |
| [src/seed.rs](src/seed.rs) | 예제 문서 데이터 — `ops`의 쓰기 함수로 입력 |
| [migrations/](migrations/) | 스키마 SQL (스키마의 원본) |

### 5.2 라우트

| 메서드 | 경로 | 핸들러 | 설명 |
|---|---|---|---|
| `POST` | `/api/graphql` | `graphql_post` | GraphQL. `Content-Type: application/json` 필요 |
| `GET` | `/api/graphql?query=...` | `graphql_get` | GraphQL (쿼리 파라미터) |
| `GET` | `/api/graphiql` | `graphiql` | GraphQL IDE |
| `GET` | `/api/health` | `health` | `ok` — 생존 확인용 |
| `POST` | `/api/accounts` | `api_upsert_accounts` | 증권 계좌 추가/수정 (`{"accounts":[...]}`). 항목에 `create_only: true`를 지정하면 이미 등록된 계좌에 대해 오류를 반환합니다. |
| `DELETE` | `/api/accounts`, `/api/accounts/<id>` | `api_delete_accounts`, `api_delete_account_one` | 증권 계좌와 해당 계좌의 보유 잔고를 함께 삭제 (`stocks` 마스터 행은 유지) |
| `POST` | `/api/market-data` | `api_update_market_data` | 환율·시세·평가 기준일 갱신 (사실 데이터 REST 전용) |
| `POST` | `/api/holdings` | `api_upsert_holdings` | 계좌별 보유 잔고 추가/수정 (사실 데이터 REST 전용, `{"holdings":[...]}`) |
| `DELETE` | `/api/holdings`, `/api/holdings/<id>` | `api_delete_holdings`, `api_delete_holding_one` | 보유 잔고 행 삭제 (`stocks` 마스터 행은 유지) |
| `POST` | `/api/stocks` | `api_upsert_stocks` | 모니터링·목표 종목 추가/수정 (`{"stocks":[...]}`) |
| `DELETE` | `/api/stocks`, `/api/stocks/<id>` | `api_delete_stocks`, `api_delete_stock_one` | 모니터링 종목 삭제 (보유 주식 0일 때만 성공) |
| `POST` | `/api/import-xlsx` | `import_xlsx_upload` | 증권사 잔고 파일(`.xlsx`, `.xls`, `.csv`) multipart 업로드 동기화 (`dry_run`, `allow_new_account`, `valuation_date` 지원) |
| `GET`, `POST`, `DELETE` | `/api/auth/mcp-token` | 상태 조회, 발급·교체, 폐기 | 개인 전용이 기본값. `POST /api/auth/mcp-token?family_read=true`로 해당 토큰에 가족 조회 허용 |
| `GET` | `/api/auth/session` | `session` | 로그인 사용자, 시스템 관리자 여부(`is_system_admin`), 가족 구성원, 받은 초대, 관리자가 보낸 초대 |
| `POST` | `/api/family/invitations` | `invite` | 관리자가 `{"email":"member@example.com"}`으로 7일간 유효한 초대 생성 |
| `POST` | `/api/family/invitations/<id>/accept` | `accept` | 받은 초대 수락 |
| `DELETE` | `/api/family/invitations/<id>` | `cancel_invitation` | 보낸 사람은 취소, 받은 사람은 거절 |
| `POST` | `/api/family/leave` | `leave` | 구성원 본인이 가족 탈퇴 |
| `DELETE` | `/api/family/members/<id>` | `remove_member` | 관리자가 현재 구성원 해제 |
| `POST` | `/api/family/transfer/<id>` | `transfer` | 관리자가 다른 구성원에게 관리 권한 이전, 남은 초대 취소 |
| `POST` | `/api/strategy/settings` | `save_strategy_settings` | 개인 원칙·개정일·한도 수정. `valuation_date`는 시세 API에서 변경 |
| `GET` | `/api/strategy/templates` | `templates` | 예시와 현재 가족이 명시적으로 공유한 버전 목록 |
| `POST`, `DELETE` | `/api/family/strategy` | `share`, `unshare` | 내 전략을 공유하거나 공유 중단 |
| `POST` | `/api/strategy/copy` | `copy` | 목록에서 선택한 `revision`을 개인 전략에 복사 |
| `GET`, `DELETE` | `/api/allocation/family-classifications`, `/api/allocation/family-classifications/<id>` | `family_classifications`, `forget_family_classification` | 가족 전용으로 저장한 내 분류 목록과 개별 삭제 |
| `POST` | `/api/import-xlsx-path` | `import_xlsx_json` | 로컬 경로 기반 엑셀 동기화 (JSON) |
| `POST` | `/api/allocation/asset-classes` | `save_asset_classes` | 대분류(자산군) 추가·수정·삭제 일괄 저장 |
| `POST` | `/api/allocation/sectors` | `save_sectors` | 섹터와 벤치마크 추가·수정·삭제 일괄 저장 |
| `POST` | `/api/sectors/<id>/watchlist` | `watch_etf_stock` | 해당 섹터의 벤치마크 상위 종목을 관심종목으로 추가 |
| `GET` | `/api/stocks/search?query={query}` | `search_stocks` | 종목명·코드로 검색해 현재 화면 기준 등록 여부와 함께 반환 |
| `POST` | `/api/stocks/watchlist` | `watch_stock` | 검색 결과의 `code`를 받아 내 원장에 모니터링 종목 등록 |
| `POST` | `/api/allocation/stocks` | `save_stocks_allocation` | 종목별 대분류·섹터 기여 비중·목표 비중 일괄 저장 |
| `GET` | `/api/me/stocks` | `personal::stocks` | 내 원장 원본·계좌별 잔고·전략과 버전 조회 |
| `POST` | `/api/me/stocks/ticker-quote`, `/api/me/stocks/<id>/ticker` | `ticker_quote`, `save_ticker` | 검색된 코드의 시세 확인과 티커 저장 |
| `POST` | `/api/me/stocks/<id>/parent`, `/display-name`, `/split` | `parent`, `display_name`, `split` | 대표 연결·해제와 선택한 설정 복사, 개인 표시명, 계좌 분리 |
| `GET/POST` | `/api/me/stocks/recheck` | `review`, `apply` | 보유 주식 재검사·이력 조회 및 선택 적용 |
| `GET` | `/api/admin/stocks` | `admin_stocks` | 관리자 본인 원장의 종목 원본과 연결 상태 조회 |
| `POST` | `/api/admin/stocks/ticker-quote` | `admin_ticker_quote` | 네이버 종목명·현재가 확인 |
| `POST` | `/api/admin/stocks/<id>/ticker` | `admin_save_ticker` | 시세 재확인 후 티커 등록·변경 |
| `POST` | `/api/admin/stocks/<id>/parent` | `admin_save_parent` | 티커 없는 원본의 대표 종목 지정·변경·해제 |
| `POST` | `/api/admin/stocks/<id>/display-name` | `admin_save_display_name` | 티커가 있는 종목의 표시명 지정·해제 |
| `GET` | `/api/admin/stock-catalog` | `catalog` | 시스템 관리자가 공통 종목·별칭과 참조 상태 조회 |
| `POST` | `/api/admin/stock-masters/create`, `/api/admin/stock-aliases/create` | `create_master`, `create_alias` | 시스템 관리자의 공통 종목·별칭 추가 및 공유 재개 |
| `POST/DELETE` | `/api/admin/stock-masters/<id>` | `update_master`, `delete_master` | 공통 종목 수정·삭제 |
| `POST/DELETE` | `/api/admin/stock-aliases` | `update_alias`, `delete_alias` | 증권사·별칭·공통 종목 ID로 특정한 연결 수정·삭제 |
| `GET/POST/DELETE` | `/api/integrations/kb` | KB 연결 설정 | 상태 조회 / 토큰 발급 확인 후 키 쌍 저장 / 연결 해제 |
| `POST` | `/api/integrations/kb/test` | KB 연결 확인 | 저장된 키로 환율 조회, 성공 시 확인 시각 갱신 |
| `POST` | `/mcp` | `mcp_post` | MCP JSON-RPC. `McpAccess` 가드(Origin → 토큰), 본문 최대 4 MiB |
| `GET`, `DELETE` | `/mcp` | `mcp_get`, `mcp_delete` | `405` |
| `GET` | `/<path..>` | `FileServer` (rank 10) | `static_dir`의 정적 파일. 빌드 결과가 없으면 `/`에 안내 페이지(`web_missing`) |

정적 파일 서버는 rank 10이라 `/api/*`, `/mcp` 라우트가 먼저 매칭됩니다.

KB증권은 XLSX와 CSV(CP949 또는 UTF-8), 미래에셋증권은 XLS, 메리츠증권·삼성증권·신한투자증권 및 일반 서식은 XLSX를 지원합니다.

**종목 식별과 재가져오기**

- `dry_run=true`이면 실제 반영과 같은 트랜잭션을 실행하고 롤백합니다. `accounts[].changes`에서 교체 전후 잔고, 원본과 매칭 결과, 중복·충돌을 검토합니다. 동일한 파일과 인자에 `preview_id`를 넣어 반영할 때, 파싱 결과·환율·원장·계좌 매핑 또는 반영 결과가 바뀌면 취소합니다. 웹 업로드와 경로 API에서 미리보기 불일치는 409입니다. 기존 호출과의 호환성을 위해 확인 번호 없는 직접 반영도 지원합니다.
- 파일과 증권사 API는 우선 티커로 찾습니다. 거래소 접미사만 다르면 정규화한 코드가 한 종목과 일치할 때 사용합니다. KB·삼성 파일의 선택적 종목코드·티커 열도 읽습니다.
- 티커가 없는 주식은 같은 계좌·통화의 확인 기록과 수동 결정을 우선하고, 같은 증권사의 별칭과 공통 별칭 순으로 확인합니다. 같은 우선순위에 여러 후보가 있거나 확인 내역과 파일 코드가 충돌하면 원본으로 보관합니다. 동명 주식의 종류가 불명확하거나 거래소·과거 코드·서로 맞지 않는 외화 잔고가 발견돼도 보류합니다. 증권사별 별칭만 일치해도 다른 원장의 분류를 복사하지 않습니다.
- 재가져오기에서 코드나 확인된 별칭을 찾으면 같은 계좌·통화의 동명 원본 한 건에 티커를 보완할 수 있습니다. 원본과 티커 보유 행이 이미 따로 있으면 공유 별칭만으로 두 행을 합치지 않습니다. 수동으로 연결을 해제한 원본은 티커 없는 파일을 다시 가져와도 자동으로 연결되지 않습니다.
- API에서 티커가 빠져도 종목명과 수량·평가에 필요한 값이 있으면 가져옵니다. 이름과 코드가 모두 없거나 평가할 수 없으면 해당 조회 결과로 잔고를 교체하지 않습니다. 티커 없는 잔고의 매도 반영은 같은 API가 동기화했던 행과 이번에 조회한 시장으로 제한합니다.
- 모든 로그인 사용자가 **설정 → 종목 관리**에서 자신의 증권사 원본을 정정할 수 있습니다. 가족 전용 분류와 다른 원장은 제외됩니다. 개인 정정은 `expected_revision`으로 종목·잔고를 검사합니다. 대표 연결은 `expected_target_revision`도 대조하고 선택한 섹터·목표·메모만 복사합니다. 사유를 기록하고 원본은 유지합니다. 티커 저장은 네이버 시세를 재확인합니다.
- 같은 계좌의 분할 잔고는 합산에 모두 반영합니다. 미확인 동명 주식은 계좌별로 구분합니다. 이전 원장의 여러 계좌가 같은 미확인 주식을 참조한 경우 새 행을 만들 때 원본의 섹터·메모·태그를 복사하고 목표는 남겨 둡니다. 수기 입력 시 이름만으로 한 행을 특정할 수 없으면 ID나 기존 티커가 필요합니다.
- 시스템 관리자는 **공통 종목**과 **별칭**을 직접 편집합니다. 로그인 계정의 Google 인증 이메일을 서버의 `ROCKET_SYSTEM_ADMIN_EMAIL`과 대소문자를 구분하지 않고 비교합니다. 가족 가입 여부, 관리자 이전, 기본 원장 소유권은 시스템 권한에 영향을 주지 않습니다. 개인·가족 보기와 무관하게 공유 데이터에 적용됩니다. 요청별 입력은 [API 목록](../docs/APIS.md)에 있습니다.

`POST /api/import-xlsx`의 계좌 동기화 시각은 파일명에 있는 `YYYY-MM-DD` 날짜의 한국 시간 자정과 엑셀 문서의 생성 시각 순으로 확인합니다. CSV는 파일명의 날짜를 확인합니다. 기준 시각을 확인할 수 없으면 서버가 업로드를 받은 시각을 사용합니다. 파일에 포함된 계좌 중 하나라도 마지막 동기화 시각이 업로드 기준 시각보다 최신이면 파일 전체를 거절합니다. `POST /api/import-xlsx-path`와 CLI의 `import` 명령은 서버가 잔고를 반영한 시각을 기록합니다.

`POST /api/allocation/sectors`의 `upsert[]`에 `benchmark_etfs`를 지정하면 그 섹터의 비교 탭을 입력 순서대로 교체합니다. 예를 들어 `{"upsert":[{"id":1,"name":"반도체","benchmark_etfs":["SOXX","091160"]}]}`입니다. 코드의 앞뒤 공백 제거와 대문자 변환 후 형식과 중복을 검사합니다. 국내 코드는 첫 글자가 숫자인 영숫자 6자, 미국 코드는 영문자 1~5자입니다. 목록을 생략하면 기존 값이 유지되며 `[]`는 전체 해제입니다. 웹은 검색 결과에서 선택하며 외부 명부의 상품 존재 여부는 조회 시 확인합니다.

`POST /api/sectors/1/watchlist`에 `{"etf":"SOXX","symbol":"AVGO"}`처럼 비교 결과의 코드를 전달합니다. 서버는 섹터에 등록한 ETF의 상위 10개 안에서 식별 가능한 종목인지 확인합니다. 예시는 해당 시점에 해당 종목이 상위 10개일 때만 유효합니다. 보유 또는 관심 종목과 중복되면 거부합니다. 유사한 미확인 보유 주식이 있으면 검색이나 ETF 비교에서 받은 ID 목록을 `reviewed`로 보내야 합니다. 저장 전 다시 대조하며 변경된 경우 409를 반환합니다. 신규 등록 시 해당 섹터 기여율이 100%인 `equity` 종목의 `id`를 반환합니다. 개인 화면에서 가족 전용 분류가 있는 티커를 관심 종목에 추가하면 기존 분류와 목표를 유지합니다. 잔고나 목표 비중은 생성하지 않습니다.

`POST /api/allocation/stocks`는 `stocks[]`의 각 항목에 `id`와 `asset_class`를 받습니다. `sector_allocations`를 보내면 해당 종목의 섹터 비중 전체를 교체합니다. 빈 배열이나 `null`은 모두 비우며, 생략하면 기존 배정을 유지합니다. 기존 배정이 바뀔 때는 `sector_change_reason`이 필요합니다. `POST /api/stocks`는 같은 비중 필드로 신규 종목도 등록할 수 있습니다. 두 경로의 `sector` 호환 입력은 단일 섹터를 100%로 배정합니다. 예시는 [MCP 종목 저장 명세](../docs/mcp.md#upsert_stocks)를 참고하세요.

**가족 전용 분류와 전략 복사**

- 가족 보유 종목을 처음 분류할 때 `X-Portfolio-View: combined`와 그 종목의 음수 ID를 `POST /api/allocation/stocks`에 보냅니다. 서버가 현재 가족과 잔고를 재확인한 뒤 내 원장에 `family_only=true`로 저장합니다. 계좌·잔고 행은 만들지 않습니다. 저장 후 ID가 바뀌므로 다시 조회합니다.
- 내 계좌 중 하나라도 수량 또는 평가액의 절댓값이 `1e-9`를 넘으면 해당 분류를 내 관리 종목으로 전환합니다. 빈 잔고만 있으면 가족 전용 분류로 유지해 개인 관심 종목과 알림에서 제외합니다. 직접 관심 종목에 추가하거나 실제로 보유한 종목은 전량 매도해도 내 관리 종목으로 남습니다.
- `POST /api/family/strategy`는 `{}`로 자산군과 섹터·그룹의 설명, 목표, 비교 ETF와 점검 한도를 공유합니다. `include_notes`로 원칙과 개정일, `include_stocks`로 가족이 보유한 종목에 저장한 내 분류와 목표를 추가합니다. 두 옵션의 기본값은 `false`입니다. 계좌나 평가액, 수량, 환율, 종목 메모와 미보유 관심 종목은 제외합니다.
- `POST /api/strategy/copy`에 `{"revision":"목록에서 받은 값","include_notes":true,"include_stocks":true}`를 보냅니다. 두 옵션을 생략하면 원칙과 종목 분류는 유지합니다. 자산군 코드·섹터 이름·그룹 이름으로 갱신하고 나머지는 유지합니다. 종목은 복사 시점에도 가족이 보유한 항목만 반영합니다. 응답에서 `stocks_copied`, `stocks_skipped`, 목표 합계 등 `warnings`를 확인합니다. 예시는 자산배분만 적용합니다.
- 공유본을 갱신하거나 공유를 중단하면 이전 버전 복사는 `409`를 반환합니다. 복사는 한 트랜잭션에서 완료되고 이후 원본 변경과 독립적입니다. 가족에서 나가면 해당 사용자의 공유본을 제거하고 기존 MCP 연결에서 가족 조회를 해제합니다. 마지막 구성원이 나가면 관리자에게도 같은 처리를 합니다.

### 5.3 요청 처리 흐름

**읽기 — GraphQL `summary`**

1. `graphql_post` → async-graphql가 쿼리를 검증하고 `Query::summary` 실행
2. 개인 조회는 `model::load_snapshot`에서 원장을 읽고 가족 조회는 `family::snapshot`에서 다른 구성원의 계좌·보유 잔고와 원장별 환율을 합칩니다.
3. `summary::compute` — 메모리에서 환산·집계·상태·경고 계산
4. async-graphql가 요청한 필드만 골라 JSON으로 응답

**쓰기 — MCP `upsert_holdings`**

1. `McpAccess` 가드: Origin 검사 → 토큰 검사 (실패 시 `403`/`401`)
2. `mcp_post`: 본문 읽기(4 MiB 제한) → `mcp::handle_raw` → `tools_call` → `run_tool`
3. `ops::upsert_holdings`: 트랜잭션 시작 → 항목마다 검증·INSERT/UPDATE(필요하면 섹터 변경 이력 INSERT) → 커밋
4. 커밋 후 전체를 다시 읽어 저장된 종목의 환산값을 계산해 응답

데이터가 수십 건 규모라 캐시 없이 요청마다 전체를 읽습니다. 그래서 다른 프로세스(stdio MCP)가 바꾼 내용도 다음 요청에 바로 반영됩니다.

## 6. 데이터베이스 스키마

스키마와 데이터 이관은 [migrations/](migrations/)의 SQLite·MySQL SQL과 [src/db.rs](src/db.rs)에서 관리합니다. 공통 종목과 원장별 설정은 [src/stock_catalog.rs](src/stock_catalog.rs)에서 함께 읽습니다.

### 6.1 ERD

```mermaid
erDiagram
    users ||--o{ users : parent
    users ||--o{ sessions : authenticates
    users ||--o{ family_invitations : invites
    asset_classes ||--o{ stocks : "asset_class → code"
    stock_master ||--o{ stock_aliases : stock_master_id
    stock_master |o--o{ stock_listings : "stock_master_id (삭제 시 NULL)"
    stock_master |o..o{ stock_alias_events : "이력 ID 보존"
    portfolios ||--o{ stock_events : portfolio_id
    stocks ||--o| family_stock_links : stock_id
    stock_master |o--o{ stocks : stock_master_id
    stocks ||--o| stock_sources : stock_id
    accounts ||--o{ stock_mappings : account_id
    stocks ||--o{ stock_mappings : stock_id
    stocks |o--o{ stock_sources : "alias_master_id → stock_master_id (동일 원장)"
    stocks ||--o{ stock_sector_allocations : "stock_id (ON DELETE CASCADE)"
    sectors ||--o{ stock_sector_allocations : "sector_id"
    stocks ||--o{ holdings : "stock_id → id (ON DELETE RESTRICT)"
    accounts |o--o{ holdings : "account_id → id (NULL = 계좌 미지정)"
    fx_rates ||--o{ holdings : "currency → currency"
    sector_groups ||--o{ sector_group_members : "group_id → id"
    sectors ||--o{ sector_group_members : "sector_id → id"
    stocks |o..o{ sector_changes : "stock_id (논리 참조, FK 없음)"

    settings {
        INTEGER portfolio_id PK,FK "원장별 한 행"
        TEXT title "기본 '가족 포트폴리오'"
        TEXT base_currency "기본 'KRW'"
        TEXT valuation_date "YYYY-MM-DD, NULL 가능"
        TEXT strategy_revised_at "YYYY-MM-DD, NULL 가능"
        REAL single_holding_max_weight "기본 30 (%)"
        REAL holding_buy_stop_pp "기본 3 (%p)"
        REAL holding_rebalance_pp "기본 5 (%p)"
        REAL rebalance_band_pp "기본 5 (%p)"
        TEXT notes "전략 메모 (markdown)"
        TEXT updated_at "UTC"
    }
    fx_rates {
        TEXT currency PK "USD, JPY ... (KRW = 1)"
        REAL rate "CHECK (rate > 0), 1단위당 KRW"
        TEXT updated_at "UTC"
    }
    asset_classes {
        TEXT code PK "equity, cash, gold, bond"
        TEXT name
        REAL target_weight "조회 범위 전체 대비 (%)"
        REAL tolerance_pp "NULL = 기본 허용 범위"
        INTEGER sort_order
    }
    sectors {
        INTEGER id PK "원장별 ID"
        TEXT name UK "COLLATE NOCASE"
        TEXT description
        TEXT benchmark_etfs "비교 탭 순서대로 ETF 코드 JSON 배열"
        REAL target_weight "위험자산 내 (%)"
        REAL max_weight "점검 상한, NULL 가능"
        REAL tolerance_pp "NULL 가능"
        INTEGER sort_order
    }
    sector_groups {
        INTEGER id PK "원장별 ID"
        TEXT name UK "COLLATE NOCASE"
        TEXT description
        REAL target_weight "NULL 가능"
        REAL max_weight "NULL 가능"
    }
    sector_group_members {
        INTEGER group_id PK,FK "ON DELETE CASCADE"
        INTEGER sector_id PK,FK "ON DELETE CASCADE"
    }
    accounts {
        INTEGER id PK "원장별 ID"
        TEXT company "증권회사, COLLATE NOCASE"
        TEXT account_number "UK (company, account_number)"
        TEXT account_type "general, isa, pension_savings, cma, gold"
        TEXT created_at "UTC"
        TEXT updated_at "UTC"
        TEXT last_synced_at "UTC, NULL 가능"
    }
    stock_master {
        INTEGER id PK "공통 ID"
        TEXT name "표준 종목명"
        TEXT symbol UK "정규화한 티커"
        TEXT exchange "거래소, NULL 가능"
    }
    stock_aliases {
        TEXT broker PK "빈 문자열은 공통 별칭"
        TEXT alias_name PK "증권사 원본명"
        INTEGER stock_master_id PK,FK
    }
    stock_listings {
        INTEGER id PK
        INTEGER stock_master_id FK
        INTEGER active_master_id UK
        TEXT name
        TEXT symbol
        TEXT code_key
        TEXT exchange
        TEXT source
        BOOLEAN verified
        TEXT valid_from
        TEXT valid_to
    }
    stock_alias_events {
        INTEGER id PK
        TEXT broker
        TEXT alias_name
        INTEGER stock_master_id
        TEXT symbol
        TEXT action
        TEXT source
        TEXT changed_at
    }
    stock_events {
        INTEGER id PK
        INTEGER portfolio_id FK
        INTEGER stock_id
        TEXT name
        TEXT action
        TEXT detail
        TEXT changed_at
    }
    family_stock_links {
        INTEGER portfolio_id PK,FK
        INTEGER stock_id PK,FK
        INTEGER member_stock_id "원장 안에서 유일한 음수 ID"
    }
    stock_mappings {
        INTEGER id PK
        INTEGER portfolio_id FK
        INTEGER account_id FK
        INTEGER stock_id FK
        TEXT currency
        TEXT raw_name
        TEXT raw_symbol
        TEXT market
        TEXT source
        TEXT status
        TEXT evidence
        TEXT confirmed_at
        TEXT last_seen_at
    }
    stock_sources {
        INTEGER portfolio_id PK,FK
        INTEGER stock_id PK,FK
        TEXT original_name "미확인 이름 또는 별도 원본명"
        TEXT original_symbol "원래 티커 표기"
        TEXT display_name "개인 표시명"
        INTEGER alias_master_id FK "같은 원장의 대표 종목이 참조하는 공통 ID"
        BOOLEAN auto_match "공유 별칭 사용 여부"
    }
    stocks {
        INTEGER portfolio_id PK,FK
        INTEGER id PK "원장별 ID"
        INTEGER stock_master_id FK "티커 없는 원본은 NULL"
        BOOLEAN family_only "가족 전용 분류, 기본 FALSE"
        TEXT asset_class FK "ON UPDATE CASCADE"
        REAL target_weight "조회 범위 전체 대비 (%), NULL 가능"
        TEXT exposures "JSON 문자열 배열"
        TEXT strategy_tags "JSON 문자열 배열"
        TEXT note "NULL 가능"
        TEXT created_at "UTC"
        TEXT updated_at "UTC"
    }
    stock_sector_allocations {
        INTEGER portfolio_id PK,FK
        INTEGER stock_id PK,FK
        INTEGER sector_id PK,FK
        REAL weight "종목 내 기여 비중 (%)"
    }
    holdings {
        INTEGER id PK "원장별 ID"
        INTEGER stock_id FK "NOT NULL, ON DELETE RESTRICT"
        TEXT api_provider "마지막 동기화 API, NULL 가능"
        TEXT owner "기본 '가족'"
        INTEGER account_id FK "NULL 가능"
        TEXT currency FK
        REAL quantity "NULL 가능"
        REAL price "보유 통화, NULL 가능"
        REAL market_value "보유 통화 기준 평가액"
        REAL cost_basis "매입단가, NULL 가능"
        REAL purchase_amount "매입금액, NULL 가능"
        REAL unrealized_gain "평가손익, NULL 가능"
        REAL return_rate "수익률(%), NULL 가능"
        TEXT created_at "UTC"
        TEXT updated_at "UTC"
    }
    sector_changes {
        INTEGER id PK "원장별 ID"
        INTEGER stock_id "stocks.id (FK 없음)"
        TEXT stock_name "변경 시점 종목명"
        TEXT from_sector "변경 전 최대 비중 섹터"
        TEXT to_sector "변경 후 최대 비중 섹터"
        TEXT allocation_details "변경 전후 섹터 비중 JSON"
        TEXT reason
        TEXT changed_at "UTC"
    }
```

`equity` 종목(`stocks`)은 하나 이상의 섹터에 평가액을 배정할 수 있습니다. 섹터 그룹은 구성 섹터들의 배정 금액을 합산합니다.
`portfolio_holdings`의 `account_id`와 `stock_id`는 같은 원장의 `portfolio_accounts`와 `portfolio_stocks`를 각각 참조합니다. 한 종목을 여러 계좌에서 보유하면 잔고 ID는 계좌별로 다릅니다. 원본을 연결해도 잔고 행과 원본 종목 ID는 유지됩니다.
조회 시 같은 원장에서 `alias_master_id`와 일치하는 대표 종목의 ID를 찾아 API의 `parent_id`로 반환합니다. 시세·자산배분·섹터·ETF 비교는 대표 종목을 사용하며 계좌별 수량과 평가액을 각각 한 번씩 반영합니다. 가족 전용 분류와 연결된 원본은 개인 관심종목 목록에서 제외합니다.
`settings`는 원장별로 한 행을 가집니다.

### 6.2 테이블 상세

인증과 원장 데이터는 한 DB에 저장합니다. `portfolios.user_id`는 `users.id`를 참조하며 사용자당 원장 하나를 연결합니다. `users.parent_id`는 현재 가족 관리자를 가리킵니다. 관리 권한 이전은 이 관계만 갱신하고 각자의 원장을 유지합니다. `sessions`는 세션 토큰 해시와 만료 시각을 저장합니다. `portfolio_key`는 기존 원장 이관 및 KB 키 파일 경로에 사용합니다.

`family_strategy_templates`는 `user_id`당 공유본 한 개를 `revision`, `shared_at`, `strategy_json`으로 저장합니다. `mcp_tokens`, `mcp_oauth_requests`, `mcp_oauth_tokens`의 `family_read`는 기본값이 `FALSE`이며 승인 시 선택한 권한을 갱신 토큰에도 유지합니다.

아래 스키마의 원장 테이블명은 원장 내부에서 쓰는 이름입니다. 실제 테이블은 `portfolio_` 접두사를 사용합니다. 각 테이블의 `portfolio_id`는 `portfolios.id`를 참조하고, 원장 안의 ID와 유일성 제약은 `portfolio_id`와 함께 적용됩니다. 잔고의 종목·계좌·환율도 같은 원장에 속하도록 복합 외래 키로 연결합니다.

표의 `NULL` 열은 NULL 허용 여부(✓ = 허용)입니다. 타임스탬프 기본값 `datetime('now')`는 UTC입니다.

#### settings — 원장별 설정

| 컬럼 | 타입 | NULL | 기본값 | 설명 |
|---|---|---|---|---|
| `portfolio_id` | INTEGER PK, FK | | — | `portfolios.id`를 참조 |
| `title` | TEXT | | `'가족 포트폴리오'` | 대시보드 제목 |
| `base_currency` | TEXT | | `'KRW'` | 표시용. 계산은 항상 원화 기준이며 바꾸는 기능은 없음 |
| `valuation_date` | TEXT | ✓ | | 평가 기준일 `YYYY-MM-DD` |
| `strategy_revised_at` | TEXT | ✓ | | 자산배분 전략 개정일 `YYYY-MM-DD` |
| `single_holding_max_weight` | REAL | | `30` | 조회 범위 전체 대비 단일 종목 비중 상한(%) |
| `holding_buy_stop_pp` | REAL | | `3` | 종목 목표 초과 시 신규 매수 중단 검토(%p) |
| `holding_rebalance_pp` | REAL | | `5` | 종목 목표 초과 시 리밸런싱 검토(%p) |
| `rebalance_band_pp` | REAL | | `5` | 자산군·섹터·그룹 기본 허용 범위(%p) |
| `notes` | TEXT | | `''` | 전략 원칙·점검 규칙 (markdown) |
| `updated_at` | TEXT | | `datetime('now')` | 마지막 수정 시각 |

#### kb_connection — KB증권 연결

원장별 `sealed` 열에 App Key와 App Secret을 봉인해 저장합니다. 워커 모드의 이관 및 백업은 [키 등록 절차](../k8s/README.md#최초-키-등록과-이관)를 따릅니다. `verified_at`은 마지막 연결 확인 시각(UTC)입니다. 상태 조회 응답에는 `configured`와 `verified_at`만 포함됩니다. 로컬 모드에서는 최초 저장 때 생성되는 `<DB 파일>.kb-key`를 DB와 함께 복구할 수 있도록 접근 권한을 제한해 따로 백업하세요. 파일을 잃어버리면 설정에서 새 키 쌍을 등록할 수 있습니다. 액세스 토큰은 프로세스 메모리에만 캐시하며, HTTP와 stdio는 요청 시 DB의 현재 연결을 확인합니다.

#### integration_schedule, integration_run_lease, integration_connections, stock_quotes

`integration_schedule`은 원장별 주기, 환율·현재가 공급자, 최근 완료한 예약 회차와 실행 결과를 보관합니다. `integration_run_lease`는 서버 간 자동 조회 중복 실행을 막는 실행권과 만료 시각을 보관합니다. `integration_connections`는 공급자별 보유종목 조회 여부와 AES-256-GCM으로 봉인한 연결 정보입니다. 워커 모드에서는 비밀번호와 API 키에 필드별 공개키 암호화를 추가하고 서버는 `.metadata-key`로 메타데이터만 읽습니다. 로컬 모드는 `.kb-key`를 사용합니다. `stock_quotes`에는 관심종목을 포함한 최신 시세를 종목·통화별로 저장합니다.

#### fx_rates — 환율

| 컬럼 | 타입 | NULL | 기본값 | 설명 |
|---|---|---|---|---|
| `currency` | TEXT PK | | — | 3자리 대문자 통화 코드 |
| `rate` | REAL | | — | 1 단위당 KRW. `CHECK (rate > 0)` |
| `updated_at` | TEXT | | `datetime('now')` | |

`KRW` 행(rate = 1)은 마이그레이션이 넣고, 앱은 KRW 환율 변경을 거부합니다. 환율을 지우는 기능은 없습니다.

#### asset_classes — Level 1 자산군

| 컬럼 | 타입 | NULL | 기본값 | 설명 |
|---|---|---|---|---|
| `code` | TEXT PK | | — | 영문 소문자·숫자·`_`. `equity`만 섹터를 가짐 |
| `name` | TEXT | | — | 표시 이름 |
| `target_weight` | REAL | | `0` | 조회 범위 전체 대비 목표(%) |
| `tolerance_pp` | REAL | ✓ | | 허용 범위(%p). NULL이면 `settings.rebalance_band_pp` |
| `sort_order` | INTEGER | | `0` | 표시 순서 (대시보드 색상 순서도 이 순서) |

#### sectors — Level 2 섹터

| 컬럼 | 타입 | NULL | 기본값 | 설명 |
|---|---|---|---|---|
| `id` | INTEGER PK | | 원장별 ID | |
| `name` | TEXT | | — | `UNIQUE COLLATE NOCASE` — 대소문자만 다른 이름 금지 |
| `description` | TEXT | | `''` | 분류 기준 설명 |
| `benchmark_etfs` | TEXT | | `[]` | 비교 탭 순서대로 ETF 코드 JSON 배열 |
| `target_weight` | REAL | | `0` | **주식 위험자산 내** 목표(%) |
| `max_weight` | REAL | ✓ | | 위험자산 내 점검 상한(%) |
| `tolerance_pp` | REAL | ✓ | | 허용 범위(%p) |
| `sort_order` | INTEGER | | `0` | 표시 순서 |

#### sector_groups / sector_group_members — 섹터 합산 점검

| 컬럼 | 타입 | NULL | 기본값 | 설명 |
|---|---|---|---|---|
| `sector_groups.id` | INTEGER PK | | 원장별 ID | |
| `sector_groups.name` | TEXT | | — | `UNIQUE COLLATE NOCASE` |
| `sector_groups.description` | TEXT | | `''` | |
| `sector_groups.target_weight` | REAL | ✓ | | 위험자산 내 합산 목표(%) |
| `sector_groups.max_weight` | REAL | ✓ | | 위험자산 내 합산 점검 상한(%) |
| `sector_group_members.group_id` | INTEGER | | — | PK, FK → `sector_groups.id` `ON DELETE CASCADE` |
| `sector_group_members.sector_id` | INTEGER | | — | PK, FK → `sectors.id` `ON DELETE CASCADE` |

#### accounts — 증권 계좌

| 컬럼 | 타입 | NULL | 기본값 | 설명 |
|---|---|---|---|---|
| `id` | INTEGER PK | | 원장별 ID | |
| `company` | TEXT | | — | 증권회사. `COLLATE NOCASE` |
| `account_number` | TEXT | | — | 계좌번호. 입력한 형식 그대로 저장 |
| `account_type` | TEXT | | — | 계좌 종류. `CHECK`로 아래 5개만 허용 |
| `created_at`, `updated_at` | TEXT | | `datetime('now')` | 앱이 쓰기마다 `updated_at`을 갱신 |
| `last_synced_at` | TEXT | ✓ | `NULL` | 마지막 보유종목 반영 시각 또는 웹에서 가져온 엑셀의 기준 시각 (RFC 3339, UTC) |

제약: `UNIQUE (portfolio_id, company, account_number)`.

| `account_type` | 이름 |
|---|---|
| `general` | 종합 |
| `isa` | ISA |
| `pension_savings` | 연금저축 |
| `cma` | CMA |
| `gold` | 금거래 |

계좌번호는 표시용 형식(하이픈 등)을 그대로 두고, 같은 계좌인지는 앱이 하이픈·공백을 빼고 비교합니다([6.4](#64-무결성-db와-애플리케이션의-역할)).

#### stock_master와 stock_aliases — 모든 원장이 공유하는 종목 정보

`stock_master`에는 공통 ID, 표준명(`name`), 티커(`symbol`), 거래소(`exchange`)를 저장합니다. 같은 티커를 등록할 때 기존 공통 ID와 표준명·거래소를 유지합니다. 시스템 관리자가 티커를 수정하면 같은 ID를 참조하는 모든 원장과 별칭이 새 티커를 따릅니다. 원장별 원본명, 표시명, 배분과 잔고는 보존합니다. 하나라도 원장이나 별칭에서 참조하는 종목은 삭제를 거절합니다.

`stock_aliases`의 기본 키는 `(broker, alias_name, stock_master_id)`입니다. 빈 `broker`는 모든 증권사에 적용합니다. 시스템 관리자가 명시적으로 공유한 원본명, 관심종목 추가 시 확인한 공인 명칭, 증권사 API가 코드와 함께 제공한 이름을 사용합니다. 개인 정정은 기본 비공개이며 파일 원문이나 내장 규칙만으로 별칭을 추가하지 않습니다.

#### stock_listings와 stock_alias_events

`stock_listings`는 정규화한 `code_key`, 표준명, 티커, 거래소, 출처와 검증 상태를 보관합니다. 활성 상장은 `active_master_id`로 한 행만 유지합니다. `valid_from`과 `valid_to`는 앱에서 변경을 기록한 시각이며 이관한 과거 행의 시작 시각은 미상입니다. 파일이나 수기 입력으로 처음 관측한 티커는 코드만 공통명으로 두고 개인 원문을 보존합니다. 시세·증권사 또는 관리자가 확인한 표준명으로 바뀌어도 기존 원장 표기를 유지합니다. 공통 ID를 삭제하면 과거 행의 참조는 NULL이 됩니다.

`stock_alias_events`는 증권사·이름·공통 ID별로 `share`와 `stop`을 기록합니다. 삭제·수정한 이전 연결은 관리자가 다시 공유하기 전까지 자동 등록되지 않습니다. 최신 100건과 범위별 영향 건수를 시스템 관리자에게만 제공합니다. 공유 이력에는 개인 계좌·수량·배분을 저장하지 않습니다.

#### portfolio_stocks — 원장별 종목 설정

| 컬럼 | 타입 | NULL | 기본값 | 설명 |
|---|---|---|---|---|
| `portfolio_id`, `id` | INTEGER PK | | — | 원장과 그 안의 종목 ID |
| `stock_master_id` | INTEGER | ✓ | | FK → `stock_master.id`. 같은 공통 ID는 한 원장에서 한 번만 참조 |
| `family_only` | BOOLEAN | | `FALSE` | 가족 보유분에만 적용하는 내 분류. 매수하거나 관심 등록하면 `FALSE`로 전환 |
| `asset_class` | TEXT | | — | FK → `asset_classes.code` `ON UPDATE CASCADE` |
| `target_weight` | REAL | ✓ | | Level 3 종목 목표(조회 범위 전체 대비 %) |
| `exposures` | TEXT | | `'[]'` | 보조 노출 태그, JSON 문자열 배열 |
| `strategy_tags` | TEXT | | `'[]'` | 전략 태그, JSON 문자열 배열 |
| `note` | TEXT | ✓ | | 분류 이유·투자 논리·모니터링 메모 |
| `created_at`, `updated_at` | TEXT | | `datetime('now')` | 앱이 쓰기마다 `updated_at`을 갱신 |

#### portfolio_stock_mappings — 계좌별 식별 기록

한 계좌에서 본 종목의 여러 표기를 저장합니다. 같은 원장의 계좌 및 종목을 복합 외래 키로 참조합니다. 원장·계좌·통화·원본명·원본 코드·종목 ID가 같으면 마지막 관측 시각을 갱신합니다. 원본 코드가 없는 경우 빈 문자열을 저장합니다. 관측의 출처(source), 근거(evidence), 시장(market), 확인 시각(confirmed_at)과 마지막 관측 시각(last_seen_at)을 구분합니다. 상태는 관측(observed), 확인(confirmed), 자동 연결 해제(blocked), 충돌(conflict)입니다.

잔고가 사라진 뒤에도 식별 기록을 유지합니다. 계좌나 원장 종목을 삭제할 때는 함께 정리합니다. 이전 데이터는 계좌와 종목을 함께 확인할 수 있는 주식 잔고만 이관하고 수동 연결과 해제를 보존합니다. 계좌가 없는 잔고, 현금, 다른 원장의 설정에는 영향을 주지 않습니다.

#### portfolio_stock_events와 portfolio_family_stock_links

`portfolio_stock_events`는 원장 안에서 가져오기·충돌·분리·정정 사유와 시각을 남깁니다. 종목이 삭제돼도 이전 기록이 남고 원장을 삭제하면 같이 정리됩니다. `/api/me/stocks/recheck`는 본인 기록 중 최근 100건을 반환합니다.

`portfolio_family_stock_links`는 티커 없는 다른 구성원의 주식을 분류할 때 조회자의 가족 전용 종목과 구성원·원본을 나타내는 음수 ID를 연결합니다. 가족 조회 시 현재 구성원의 실제 보유분만 적용합니다. 이관 시 일대일로 확인되는 기존 가족 전용 분류만 연결하고 동명 후보가 여러 개면 설정을 보존한 채 수동 재분류를 기다립니다. 티커가 있는 주식은 정규 코드로 합산하며 현금 등은 자산군과 이름을 대조합니다.

#### portfolio_stock_sources — 원장별 원본과 표시명

기본 키 `(portfolio_id, stock_id)`는 같은 원장의 종목을 참조합니다. 티커가 없는 종목, 표준명과 다른 원본명(`original_name`), 기존 거래소 접미사 등 다른 티커 표기(`original_symbol`), 개인 표시명(`display_name`)을 보존할 때 사용합니다. 같은 티커인 동안에만 기존 표기를 복원합니다. 수동으로 연결을 해제하면 해당 원본의 `auto_match`가 꺼집니다.

`(portfolio_id, alias_master_id)`는 `portfolio_stocks(portfolio_id, stock_master_id)`의 복합 외래 키입니다. 연결은 한 단계만 허용합니다. 원본의 분류, 목표, 메모는 보존하고 조회에는 대표 종목의 설정을 적용합니다. 연결을 해제하면 원래 설정으로 돌아갑니다. 연결 중인 대표 종목의 티커를 비우거나 관계에 참여하는 행을 삭제할 수 없습니다.

#### stock_sector_allocations — 종목의 섹터 기여 비중

실제 테이블은 `portfolio_stock_sector_allocations`입니다. 기본 키는 `(portfolio_id, stock_id, sector_id)`입니다.
종목과 섹터는 각각 동일 원장의 복합 외래 키로 연결됩니다. 종목을 삭제하면 해당 비중이 함께 삭제되며 비중이 배정된 섹터는 삭제할 수 없습니다.
`weight`는 0% 초과 100% 이하입니다. 앱에서 종목 내 합계가 100% 이하인지 검사하며 나머지 비중은 미분류로 집계합니다.

#### holdings — 보유 잔고 원장 (계좌별 한 행)

| 컬럼 | 타입 | NULL | 기본값 | 설명 |
|---|---|---|---|---|
| `id` | INTEGER PK | | 원장별 ID | |
| `stock_id` | INTEGER | | — | FK → `stocks.id` `ON DELETE RESTRICT` |
| `api_provider` | TEXT | ✓ | | 마지막으로 가져온 증권사 API. 파일·수동 입력은 NULL |
| `owner` | TEXT | | `'가족'` | 소유자 |
| `account_id` | INTEGER | ✓ | | FK → `accounts.id`. NULL = 계좌 미지정(은행 예금·실물 금 등) |
| `currency` | TEXT | | — | FK → `fx_rates.currency` |
| `quantity` | REAL | ✓ | | 보유 수량 |
| `price` | REAL | ✓ | | 보유 통화 기준 가격 |
| `market_value` | REAL | | — | 보유 통화 기준 평가액. 수량·가격이 모두 있으면 앱이 곱으로 맞춤 |
| `cost_basis` | REAL | ✓ | | 매입단가 (보유 통화 기준) |
| `purchase_amount` | REAL | ✓ | | 매입금액 (보유 통화 기준) |
| `unrealized_gain` | REAL | ✓ | | 평가손익 (보유 통화 기준) |
| `return_rate` | REAL | ✓ | | 수익률 (%) |
| `created_at`, `updated_at` | TEXT | | `datetime('now')` | 앱이 쓰기마다 `updated_at`을 갱신 |

인덱스: `idx_holdings_stock (stock_id)`, `idx_holdings_account (account_id)`.

#### sector_changes — 종목 섹터 비중 변경 이력

| 컬럼 | 타입 | NULL | 기본값 | 설명 |
|---|---|---|---|---|
| `id` | INTEGER PK | | 원장별 ID | |
| `stock_id` | INTEGER | | — | 종목 id (`stocks.id`). **FK 없음** — 종목을 지워도 이력을 남기기 위해 |
| `stock_name` | TEXT | | — | 변경 시점의 종목명 |
| `from_sector`, `to_sector` | TEXT | ✓ | | 변경 전후 최대 비중 섹터 이름. 배정이 비어 있으면 NULL |
| `allocation_details` | TEXT | ✓ | | 변경 전후의 섹터 이름과 비중 목록을 담은 JSON. 기존 단일 섹터 이력은 100%로 해석 |
| `reason` | TEXT | | — | 변경 사유 (앱에서 필수) |
| `changed_at` | TEXT | | `datetime('now')` | |

이력은 섹터를 id가 아닌 이름으로 남기므로, 나중에 섹터 이름을 바꾸거나 지워도 당시 기록이 그대로 읽힙니다.

### 6.3 마이그레이션이 넣는 기본 행

| 테이블 | 행 |
|---|---|
| `settings` | 원장별 한 행 (나머지는 기본값) |
| `fx_rates` | `KRW`, rate `1` |
| `asset_classes` | `equity`(주식 위험자산, 1) · `cash`(현금, 2) · `gold`(금, 3) · `bond`(채권, 4) — 목표 비중은 모두 0 |

목표 비중, 섹터, 그룹, 다른 환율, 종목은 `seed` 명령이나 MCP 도구로 넣습니다.

### 6.4 무결성: DB와 애플리케이션의 역할

| 규칙 | 보장하는 곳 |
|---|---|
| `settings`는 한 행 | DB `CHECK` |
| 환율 > 0 | DB `CHECK` + 앱 |
| 섹터·그룹 이름 중복 금지(대소문자 무시) | DB `UNIQUE COLLATE NOCASE` + 앱 사전 검사(오류 메시지) |
| 종목의 자산군·통화·섹터가 존재 | DB 외래키 + 앱 사전 검사 |
| 종목이 있는 자산군·섹터·통화·계좌는 삭제 불가 | DB 외래키(NO ACTION) + 앱 사전 검사 |
| 종목의 계좌가 존재 | DB 외래키 + 앱 사전 검사 |
| 계좌 종류는 5개 코드 중 하나 | DB `CHECK` + 앱(코드 또는 한글 이름을 코드로 변환) |
| 계좌 중복 금지 | DB `UNIQUE (portfolio_id, company, account_number)` + 앱(증권회사 대소문자·계좌번호 하이픈/공백 무시) |
| 같은 계좌·통화에서 동일 종목의 잔고가 여러 행인 경우 | 분할 잔고를 보존하고 미리보기에서 중복 가능성 표시 |
| 그룹·섹터 삭제 시 그룹 구성 행 정리 | DB `ON DELETE CASCADE` (앱도 먼저 지움) |
| 섹터 기여 비중은 `equity` 종목만, 합계 100% 이하 | 앱 |
| 비중 0~100, 수량·가격 ≥ 0, 날짜 형식, 통화 코드 형식 | 앱 |
| `symbol` 대문자, 태그 공백·중복 제거 | 앱 |
| `market_value = quantity × price` | 앱 |
| 섹터 변경 시 사유 필수 + 이력 기록 | 앱 (한 트랜잭션) |
| KRW 환율 = 1, `equity` 자산군 삭제 금지 | 앱 |
| 목표 합계 100% | 강제하지 않음 — 경고만 |

앱 규칙은 MCP 도구(`ops.rs`)를 거칠 때만 지켜집니다. `sqlite3`로 직접 고치면 이 규칙을 우회하게 되므로 가능하면 MCP 도구를 쓰세요.
직접 고쳐야 한다면 `sqlite3` 세션마다 `PRAGMA foreign_keys = ON;`을 먼저 실행하세요(SQLite 기본값은 OFF).

### 6.5 값 표현

| 항목 | 저장 방식 |
|---|---|
| 금액·비중 | `REAL` (f64). 원화 반올림은 응답을 만들 때만 함 |
| 날짜 | `TEXT` `YYYY-MM-DD` |
| 시각 | `TEXT` UTC `YYYY-MM-DD HH:MM:SS` (DB 기본값 `datetime('now')`와 앱의 `chrono::Utc::now()`가 같은 형식) |
| 태그 | `TEXT`에 JSON 배열. 읽을 때 파싱에 실패하면 빈 배열로 취급 |
| id | 종목 마스터에는 공통 ID를 사용하고 API에서는 원장별 정수 ID를 사용합니다. SQLite의 `seed --force`는 선택한 원장의 ID 순번을 초기화합니다. |

## 7. 연결과 트랜잭션

모든 원장은 프로세스의 DB 연결 풀 하나를 공유합니다. SQLite 연결은 [src/db.rs](src/db.rs)에서 다음과 같이 설정합니다.

| 설정 | 값 | 이유 |
|---|---|---|
| `max_connections` / `min_connections` | 1 / 1 | 쓰기 트랜잭션이 "읽고 나서 쓰기"를 하므로, 연결이 여러 개면 동시에 쓰기로 올라가면서 `SQLITE_BUSY`가 날 수 있음. 프로세스 안에서는 연결 하나로 직렬화 |
| `journal_mode` | WAL | 웹 서버와 stdio MCP 프로세스가 같은 파일을 동시에 사용. 읽기가 쓰기를 막지 않음 |
| `busy_timeout` | 5초 | 다른 프로세스가 쓰는 중이면 최대 5초 기다림 |
| `foreign_keys` | ON | 연결마다 켬 |
| `create_if_missing` | true | 파일이 없으면 생성 |
| sqlx 쿼리 로그 | 끔 | Rocket 로그에 SQL이 섞이지 않게 |

- **쓰기 도구 호출 하나 = 트랜잭션 하나**입니다(`db.begin_write()` → 작업 → `commit()`). 중간에 `?`로 빠져나가면 `DatabaseTransaction`이 drop되면서 롤백됩니다.
- 트랜잭션 안의 모든 조회·쓰기는 `&txn`을 씁니다. 연결이 하나뿐이라 트랜잭션 중에 `db`(풀)를 쓰면 연결을 기다리다 막힙니다.
  원장 ID를 담는 `PortfolioDb`를 사용해 트랜잭션과 연결 풀 모두에서 같은 원장 범위를 적용합니다.
- 포트폴리오 조회는 읽기 트랜잭션에서 종목, 섹터 비중, 보유 내역을 함께 읽습니다.

## 8. 스키마 변경 (마이그레이션)

MySQL은 `schema_migrations`, SQLite는 `PRAGMA user_version`에 스키마 버전을 기록합니다. SQLite 버전 9와 MySQL 버전 3에서 기존 기본 원장과 개인 원장을 `portfolio_*` 테이블로 복사합니다. 복사와 버전 기록은 한 트랜잭션에서 커밋하며, 이전 원장 ID와 로그인 정보를 보존합니다. 이관 원본도 보관됩니다. 개인 원장 파일 또는 스키마를 읽을 수 없으면 서버 시작에 실패하고 다음 시작에서 이관을 재시도합니다.

| 버전 | 파일 | 내용 |
|---|---|---|
| 1 | [001_init.sql](migrations/001_init.sql) | 초기 스키마와 기본 행 |
| 2 | [002_accounts.sql](migrations/002_accounts.sql) | `accounts` 테이블, `holdings.account_id`(FK, NULL 허용) + 인덱스. 기존 종목은 모두 계좌 미지정 |
| 3 | [003_holding_details.sql](migrations/003_holding_details.sql) | `holdings` 테이블에 `cost_basis`, `purchase_amount`, `unrealized_gain`, `return_rate` 컬럼 추가 |
| 4 | [004_stocks.sql](migrations/004_stocks.sql) | `stocks` 마스터 테이블 신설, `holdings`를 계좌별 보유 잔고 원장(`stock_id` FK, `ON DELETE RESTRICT`)으로 분리, `sector_changes`를 `stock_id`/`stock_name` 기준으로 이관 |
| 5 | [005_kb_connection.sql](migrations/005_kb_connection.sql) | KB 연결 정보와 확인 시각 |
| 6–8 | [migrations/](migrations/) | 로그인, 가족 관계, MCP 토큰과 OAuth |
| 9 | [009_portfolios.sql](migrations/009_portfolios.sql) | 단일 SQLite DB와 원장별 키·외래 키 |
| 10 | [010_integrations.sql](migrations/010_integrations.sql) | 원장별 연동과 최신 시세 (MySQL 버전 4) |
| 11 | [011_account_sync.sql](migrations/011_account_sync.sql) | 계좌별 마지막 동기화 시각 (MySQL 버전 5) |
| 12 | [012_stock_sector_allocations.sql](migrations/012_stock_sector_allocations.sql) | 종목별 섹터 비중과 변경 이력. 기존 단일 섹터를 100%로 이관 (MySQL [버전 6](migrations/mysql/006_stock_sector_allocations.sql)) |
| 13 | [013_integration_lease.sql](migrations/013_integration_lease.sql) | 자동 조회 실행권과 중단된 예약 재처리 (MySQL [버전 7](migrations/mysql/007_integration_lease.sql)) |
| 14 | [014_sector_benchmarks.sql](migrations/014_sector_benchmarks.sql) | 기존 섹터에 빈 벤치마크 목록 추가 (MySQL [버전 8](migrations/mysql/008_sector_benchmarks.sql)) |
| 15 | [015_family_classification.sql](migrations/015_family_classification.sql) | 가족 전용 분류 표시. 기존 종목은 모두 유지 (MySQL [버전 9](migrations/mysql/009_family_classification.sql)) |
| 16 | [016_mcp_family_read.sql](migrations/016_mcp_family_read.sql) | 연결별 가족 조회 동의. 기존 연결은 개인 전용 (MySQL [버전 10](migrations/mysql/010_mcp_family_read.sql)) |
| 17 | [017_family_strategies.sql](migrations/017_family_strategies.sql) | 사용자가 직접 공유한 전략 (MySQL [버전 11](migrations/mysql/011_family_strategies.sql)) |
| 18 | [018_stock_parents.sql](migrations/018_stock_parents.sql) | 원본과 대표 종목의 관계, 표시명, 잔고 동기화 출처 (MySQL [버전 12](migrations/mysql/012_stock_parents.sql)) |
| 19 | [019_stock_master.sql](migrations/019_stock_master.sql) | 공통 종목·별칭과 원장별 설정 분리, [기존 종목 이관](src/db/stock_master.rs) (MySQL [버전 13](migrations/mysql/013_stock_master.sql)) |
| 20 | [020_stock_mappings.sql](migrations/020_stock_mappings.sql) | 계좌별 원본 식별 기록과 기존 잔고 이관 (MySQL [버전 14](migrations/mysql/014_stock_mappings.sql)) |
| 21 | [021_alias_events.sql](migrations/021_alias_events.sql) | 별칭 공유·중지 이력 (MySQL [버전 15](migrations/mysql/015_alias_events.sql)) |
| 22 | [022_stock_events.sql](migrations/022_stock_events.sql) | 개인 정정 이력 (MySQL [버전 16](migrations/mysql/016_stock_events.sql)) |
| 23 | [023_stock_listings.sql](migrations/023_stock_listings.sql) | 현재·과거 상장 정보와 출처 (MySQL [버전 17](migrations/mysql/017_stock_listings.sql)) |
| 24 | [024_family_stock_links.sql](migrations/024_family_stock_links.sql) | 구성원별 미확인 주식 분류와 일대일인 기존 분류 이관 (MySQL [버전 18](migrations/mysql/018_family_stock_links.sql)) |

**공통 종목 이관**

기존 서버와 CLI를 중지하고 DB 전체를 백업한 뒤 같은 DB를 새 버전으로 엽니다. 첫 연결에서 자동으로 이관합니다. SQL 파일과 Rust 코드가 함께 동작하므로 SQL만 따로 적용하지 않습니다. 이전 버전으로 되돌릴 때는 이관 전 백업을 복원합니다.

정규화한 티커가 같으면 공통 종목을 재사용합니다. 한 원장에 `005930`과 `005930.KS`처럼 별도 행이 이미 있으면 각각의 ID와 설정을 유지하기 위해 기존 코드별로 구분합니다. 기존 대표 연결은 원본과 대표 양쪽의 배분·잔고·메모를 유지합니다. 티커가 없는 독립 행은 이름만으로 합치지 않습니다.

SQLite는 외래 키 검사까지 한 트랜잭션에서 실행합니다. MySQL은 DB별 잠금 아래 테이블과 참조 열을 추가하고, 데이터 복사와 검증이 커밋된 뒤 기존 열을 제거합니다. 중간에 서버가 중단되면 다음 연결에서 완료한 단계를 확인하고 재시도합니다.

**규칙**

- 이미 배포한(다른 DB에 적용된) SQL 파일은 **고치지 말고** 새 파일을 추가합니다. 적용된 버전은 다시 실행하지 않습니다.
- SQLite의 `ALTER TABLE`로는 컬럼 추가, 이름 변경, 삭제(PK·UNIQUE·외래키·인덱스·CHECK에 걸리지 않은 컬럼만)까지 됩니다.
  컬럼 타입이나 제약을 바꾸려면 새 테이블 생성 → 데이터 복사 → 기존 테이블 삭제 → 이름 변경 순서로 다시 만들어야 합니다.
  이때 외래키로 참조되는 테이블이면 마이그레이션 SQL 안에서 `PRAGMA foreign_keys`를 바꿀 수 없으므로(트랜잭션 안에서는 무시됨) 참조 무결성을 직접 확인하세요.
- `NOT NULL` 컬럼을 추가할 때는 `DEFAULT`가 있어야 기존 행에 적용됩니다.

**예: 종목에 매입 단가 컬럼 추가**

```sql
-- migrations/010_add_holding_avg_cost.sql
ALTER TABLE portfolio_holdings ADD COLUMN avg_cost REAL;
```

수정 체크리스트 (`002_accounts.sql`도 이 순서로 반영했습니다):

1. 새 스키마 SQL을 작성하고 `db.rs`에 스키마 버전 적용 단계를 추가
2. `entity/holding.rs`의 `Model`에 `pub avg_cost: Option<f64>` 추가
3. `model.rs`의 `Holding`과 `From<holding::Model>`에 필드 추가
4. `ops.rs`: `HoldingInput`에 입력 필드, `upsert_one`에 병합 로직, `holding::ActiveModel { ... }` 리터럴에 컬럼 추가
   — ActiveModel을 모든 필드를 적어 만들기 때문에, 빠뜨리면 **컴파일 오류**로 알려 줍니다
5. 응답에 보이려면 `summary.rs`의 `HoldingView`에 필드 추가 → MCP와 GraphQL에 함께 반영
6. `mcp.rs`의 `upsert_holdings` `inputSchema`에 필드 설명 추가
7. 대시보드에서 쓰면 `web/src/api.ts`의 쿼리와 타입 수정
8. 문서: 이 파일의 ERD와 테이블 상세, [docs/mcp.md](../docs/mcp.md), [docs/graphql.md](../docs/graphql.md) 부록(`cargo run -q -- schema`)

새 버전 바이너리는 예전 DB를 자동으로 올리지만, 반대로 새 DB를 예전 바이너리로 여는 것(다운그레이드)은 지원하지 않습니다.

## 9. 운영

### 9.1 백업

전체 가족 데이터를 복원하려면 DB와 각 원장의 키 파일을 보관합니다. 워커 모드에는 `.metadata-key`와 별도 RSA 개인키 백업이 필요하고 로컬 모드에는 `.kb-key`가 필요합니다. SQLite의 개인 원장 키는 `<database_path>.members/` 아래에 있고, MySQL의 키는 `mysql_key_dir` 아래에 있습니다. 통합 전 백업에는 기존 SQLite 개인 원장 파일 또는 MySQL 개인 DB도 포함합니다. 일괄 파일 복사 시 서버와 CLI를 먼저 종료합니다.


서버가 실행 중이어도 SQLite 온라인 백업으로 일관된 사본을 만들 수 있습니다(macOS 기본 `sqlite3` 사용).

```bash
sqlite3 data/portfolio.db ".backup data/backup-$(date +%Y%m%d).db"
```

WAL 모드라서 DB 파일(`portfolio.db`)만 `cp`하면 아직 체크포인트되지 않은 최근 변경(`portfolio.db-wal`)이 빠질 수 있습니다. 백업은 `.backup`을 쓰세요.

### 9.2 복구와 점검

```bash
# 1) 서버와 stdio MCP 프로세스를 모두 종료
# 2) 백업으로 교체하고, 이전 DB의 WAL/SHM 파일을 지움 (남아 있으면 새 파일에 잘못 적용될 수 있음)
cp data/backup-20261113.db data/portfolio.db
rm -f data/portfolio.db-wal data/portfolio.db-shm
# 3) 무결성 확인 (둘 다 ok / 빈 출력이면 정상)
sqlite3 data/portfolio.db "PRAGMA integrity_check; PRAGMA foreign_key_check;"
```

### 9.3 데이터 초기화

```bash
cargo run -- seed --force        # 예제 데이터로 되돌리기 (스키마는 유지)
rm data/portfolio.db*            # 완전히 비우기 — 다음 실행 때 빈 스키마로 다시 생성
```

### 9.4 외부 노출과 배포

- release 빌드: `cargo build --release` → `target/release/stock-portfolio`. 실행에 필요한 것은 바이너리, `Rocket.toml`(또는 환경 변수),
  `web/dist`, DB 디렉터리입니다.
- Docker 이미지와 `https://stock.ster.pe.kr` 배포 절차는 [Kubernetes 배포 문서](../k8s/README.md)에 있습니다.
- 다른 컴퓨터에서 접속하게 하려면 `address = "0.0.0.0"`으로 바꿉니다. HTTP MCP 토큰은 Google 로그인 후 설정 화면에서 발급합니다.
  HTTPS 리버스 프록시 뒤에서 `ROCKET_PUBLIC_URL`을 실제 서비스 주소로 설정합니다.

```bash
ROCKET_ADDRESS=0.0.0.0 \
ROCKET_STATIC_DIR=/opt/stock/web/dist \
./target/release/stock-portfolio --db /var/lib/stock/portfolio.db
```

### 9.5 로그

| 출처 | 출력 | 예 |
|---|---|---|
| Rocket (요청·라우트·시작 정보) | stdout | `POST /api/graphql application/json:` `>> Matched: (graphql_post) ...` |
| 앱 | stderr | `[db] 경로`, `[web] ... 안내 페이지`, `[graphql] 오류: ...` |
| stdio MCP | stderr만 | `[stock-portfolio] MCP stdio 서버 시작` |

Rocket 로그 양은 `log_level`(또는 `ROCKET_LOG_LEVEL`)로 조절합니다. release 빌드 기본값은 `critical`이라 요청 로그가 나오지 않습니다.
요청 로그의 `I/O Error: NotFound`는 정적 파일 서버가 없는 경로를 받은 것(404)이라 문제가 아닙니다.

## 10. 점검

자동화된 테스트(`#[test]`)는 아직 없습니다. 비중·경고 계산(`summary.rs`)은 DB 없이 `Portfolio` 값만으로 동작하므로 단위 테스트를 붙이기 쉬운 곳입니다.

수정 후 확인 순서:

```bash
cargo clippy                                     # 경고 0개 유지

# 임시 DB로 seed와 계산 결과 확인 (실제 DB는 건드리지 않음)
rm -f /tmp/smoke.db*
cargo run -q -- seed --db /tmp/smoke.db
echo '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_portfolio_summary"}}' \
  | cargo run -q -- mcp --db /tmp/smoke.db 2>/dev/null
# → total_value 74728665, equity_value 64841318 (예제 문서와 1원 이내)

# 서버 엔드포인트
curl -s localhost:8000/api/health                                            # ok
curl -s -X POST localhost:8000/api/graphql -H 'Content-Type: application/json' \
  -d '{"query":"{ summary { totalValue holdingCount } }"}'
curl -s -X POST localhost:8000/mcp -d '{"jsonrpc":"2.0","id":1,"method":"ping"}'  # {"result":{}}
```

GraphQL 타입을 바꿨다면 `cargo run -q -- schema`로 [docs/graphql.md](../docs/graphql.md#부록-전체-스키마-sdl) 부록도 갱신하세요.
