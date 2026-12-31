# stock-portfolio

가족 포트폴리오의 **보유 종목·평가액·현재 비중·목표 비중**을 SQLite 또는 MySQL에 저장하고,
MCP(Model Context Protocol)로 조회/재설정하며, React 대시보드로 현재 상태를 보여주는 Rust 서버입니다.
(Rocket · SeaORM · async-graphql)

- 실제 매매·주문 기능은 없습니다. 데이터 저장과 비중 계산만 합니다.
- 관리 체계는 [example/portfolio_allocation_strategy.md](example/portfolio_allocation_strategy.md)를 따릅니다:
  **자산군(Level 1) → 섹터(Level 2, 주식 위험자산 내부) → 개별 종목 한도(Level 3)**

```
┌──────────────┐  POST /mcp (Streamable HTTP)  ┌──────────────────────────┐
│ MCP 클라이언트 │ ─────────────────────────────▶│  Rocket 서버 (Rust)       │
│ (Claude 등)   │  또는 stdio (`... mcp`)        │  ├─ /mcp    MCP JSON-RPC  │──▶ SQLite / MySQL
└──────────────┘                                │  ├─ /api/graphql (Query)  │   server/data/portfolio.db
┌──────────────┐  POST /api/graphql · /api/*    │  ├─ /api/*  REST 쓰기 API │
│ 브라우저 / API │ ─────────────────────────────▶│  └─ /       React 빌드     │
└──────────────┘                                └──────────────────────────┘
```

## 문서

| 문서 | 내용 |
|---|---|
| [server/README.md](server/README.md) | 서버 빌드·실행, CLI, 설정, 코드 구조, **REST API**, **DB 스키마(ERD)**, 마이그레이션, 백업·운영 |
| [web/README.md](web/README.md) | 대시보드 개발·빌드, 데이터 흐름, 화면·차트 구성, 색·숫자 표기 규칙 |
| [k8s/README.md](k8s/README.md) | `https://stock.ster.pe.kr` 배포, Docker 이미지, Kubernetes와 데이터 백업 |
| [docs/APIS.md](docs/APIS.md) | 네이버 증권·증권사 Open API 등 외부 연동과 Stock API의 호출 경로, 인증 방식, 용도 |
| [docs/mcp.md](docs/mcp.md) | MCP 연결 방법(ChatGPT·Gemini CLI·Claude·Inspector), 전송·인증, 도구 레퍼런스, 투자 전략 설정·섹터 ETF 탐색 프롬프트와 작업 흐름 |
| [GPTPlugin](GPTPlugin/README.md) | ChatGPT 투자 전략 설정 플러그인 사용법과 ZIP 빌드 |
| [docs/graphql.md](docs/graphql.md) | GraphQL 요청 방법, Query·타입 레퍼런스, 예시 쿼리, 전체 스키마 |
| [example/portfolio_allocation_strategy.md](example/portfolio_allocation_strategy.md) | 자산배분 전략 문서 (seed 데이터와 규칙의 출처) |

## 빠른 시작

```bash
# 1) 웹 대시보드 빌드 (web/dist 생성)
cd web && npm install && npm run build && cd ..

# 2) Google OAuth 설정 후 서버 실행 → http://localhost:8000
cd server
export ROCKET_GOOGLE_CLIENT_ID='웹 클라이언트 ID'
export ROCKET_GOOGLE_CLIENT_SECRET='웹 클라이언트 보안 비밀번호'
cargo run                    # = cargo run -- serve
```

서버 명령은 **`server/` 디렉터리에서 실행**합니다(설정의 상대 경로가 실행 위치 기준).
웹 개발 중에는 `cd web && npm run dev`(5173)로 띄우면 `/api`가 8000번 서버로 프록시됩니다.

CLI 명령·옵션, 설정 키(포트, DB 경로 등), 배포 방법은 **[server/README.md](server/README.md)** 를 보세요.

## Google 로그인과 가족 포트폴리오

Google Cloud에서 OAuth 클라이언트 유형으로 **웹 애플리케이션**을 선택합니다. 기본 승인 리디렉션 URI는 `http://localhost:8000/api/auth/google/callback`입니다. Vite로 개발할 때는 서버의 `ROCKET_PUBLIC_URL=http://localhost:5173`과 해당 포트의 콜백 URI를 함께 설정합니다. 배포 환경에서는 실제 HTTPS 주소를 사용합니다. [Google 웹 서버 OAuth 설정](https://developers.google.com/identity/protocols/oauth2/web-server)

- SQLite와 MySQL 모두 로그인 정보와 각 사용자의 원장을 하나의 DB에 저장합니다. 첫 로그인 때 개인 원장과 **현금, 채권, 주식 위험자산**이 생성됩니다. 설정에서 자산군과 섹터를 추가하고 목표 비중을 정할 수 있습니다.
- 상단 **가족 관리**에서 관리자가 Google 이메일을 입력합니다. 같은 이메일로 로그인한 상대방이 7일 안에 초대를 수락하면 서로의 계좌와 보유 잔고를 볼 수 있습니다. 관리자는 초대를 취소하고 구성원을 해제하거나 관리자 권한을 이전할 수 있습니다. 초대받은 사람은 초대를 거절할 수 있고 구성원은 직접 탈퇴할 수 있습니다.
- 두 명 이상이면 맨 위에서 **내 포트폴리오**와 **가족 전체 포트폴리오**를 전환합니다. 처음에는 개인 화면이 열리고 이후 브라우저가 사용자별 마지막 선택을 기억합니다. 가족 전체에는 본인이 포함됩니다.
- **두 화면 모두 로그인한 사람의 전략**으로 계산합니다. 예를 들어 내가 3주, 가족이 2주 보유한 종목을 내가 반도체로, 가족이 AI로 분류하면 각자 가족 화면에서 5주 전부가 자신의 분류에 반영됩니다. 관리자도 다른 사람의 계좌·전략·연동을 변경할 수 없습니다.
- **설정 → 투자철학**에서 원칙과 점검 기준을 작성하고, **설정 → 자산배분**에서 자산군·섹터·종목의 목표와 기여율을 정합니다. 예시 자산배분이나 가족이 직접 공유한 전략으로 시작해도 됩니다. 복사 후의 변경은 각자 관리합니다.
- 가족 평가액은 원장마다 저장된 환율로 환산합니다. 같은 티커는 합산합니다. 티커가 없는 주식은 구성원과 원본 ID로 구분하고 현금은 같은 이름과 자산군끼리 묶습니다. 가족 전용 분류는 개인 관심종목에서 제외됩니다.
- **설정 → 엑셀 가져오기**에서 파일을 고른 뒤 계좌별 신규·갱신·삭제, 중복 의심 잔고와 충돌 사유를 확인합니다. 반영하면 파일에 포함된 계좌의 잔고를 교체합니다. 빠진 행이 있는지 확인하고 필요한 경우 취소 후 전체 파일을 다시 선택하세요.
- 로그인한 모든 사용자는 **설정 → 종목 관리 → 미확인 보유 주식**에서 자기 원본을 정정할 수 있습니다. 기존 티커가 있으면 **대표 종목 연결**로 배분·목표·메모를 비교하고, 없으면 **티커 등록**에서 종목명을 검색한 뒤 시세를 확인합니다. 새 별칭으로 과거 원본을 찾으려면 **미확인 재검사 · 이력**을 사용합니다.
- **시스템 관리자**만 공통 종목과 별칭을 직접 추가·조회·수정·삭제합니다. `ROCKET_SYSTEM_ADMIN_EMAIL`에 지정한 Google 계정 한 개에만 부여되며 가족 관리자 이전과 무관합니다. 개인 정정은 시스템 관리자도 기본값이 **내 원장만**입니다. 원본명을 공유할 때는 해당 증권사 또는 모든 증권사를 명시적으로 선택합니다.
- [종목 식별 개선 계획과 검증 결과](SCHEMA_UPDATE.md)에 이관 범위, 네 가지 주요 사례의 DB 변경과 화면 조작, 예외 상황을 정리했습니다.
- 기존 `data/portfolio.db`를 이어받으려면 그 소유자의 첫 로그인 **전에** `ROCKET_LEGACY_OWNER_EMAIL`을 지정하세요. 기존 설정과 잔고를 보존하며, 다른 Google 계정은 빈 원장으로 시작합니다. CLI는 기본 원장을 열며 `--user <email>`로 개인 원장을 선택할 수 있습니다. HTTP MCP는 인증한 계정의 원장을 엽니다. 기존 원장 이관과 백업은 [서버 문서](server/README.md#91-백업)에 있습니다.

## 환율·현재가·보유종목 연동

**설정 → 연동**에서 환율과 현재가 공급자를 각각 선택하고 API 키를 등록합니다. 보유종목을 가져올 증권사는 **보유종목 조회**를 켭니다. 자동 조회는 기본 1일이며 **Sync**를 누르면 저장된 연결로 바로 조회합니다. 자동 조회 시간과 공급자별 서버 설정은 [연동 가이드](server/README.md#외부-api-연동)를 참조하세요.

## 섹터 분석

1. **섹터** 탭에서 섹터별 평가액과 목표 대비 비중을 확인합니다. 섹터를 누르면 설명, 보유 비중 차트와 비교표, 보유·관심종목이 한 화면에 열립니다.
2. 상세 화면 상단의 **섹터 기여율 적용** 스위치로 표시 기준을 선택합니다. 기본값은 켜짐입니다. 켜면 종목별 보유액에 이 섹터의 기여율을 곱하고, 끄면 이 섹터에 속한 종목의 보유액을 전부 반영합니다.
3. **보유 종목** 카드의 도넛과 표는 ETF와 시총을 확인할 수 없는 종목까지 포함해 섹터 내 비중을 보여 줍니다. 도넛 조각이나 표의 종목명을 선택하면 해당 종목의 비중과 금액이 도넛 가운데에 표시됩니다.
4. **보유 비중 비교**는 첫 탭인 **시가총액**으로 열립니다. 시총을 확인한 보유 기업끼리 시가총액과 선택한 기준의 평가액을 각각 100%로 환산합니다. 벤치마크 ETF를 등록하지 않아도 사용할 수 있습니다.
5. **벤치마크 설정**을 누르면 **설정 → 자산배분 → 위험자산 섹터 및 목표 비중**으로 이동합니다. 국내·미국 상장 ETF를 검색해 추가하고 **섹터 저장**을 누르면 시가총액 탭 뒤에 ETF별 탭이 생깁니다.
6. **ETF 탭**에서는 ETF의 상위 10개 편입 비중을 이 섹터의 모든 보유 종목 기준으로 계산한 비중과 비교합니다. **+ 관심종목**을 누르면 해당 섹터에 미보유 종목이 추가됩니다. 잔고와 목표 비중은 그대로 유지됩니다.

예를 들어 각각 400만원씩 보유한 두 종목을 이 섹터에 25%와 100%씩 배정했다면, 스위치를 켰을 때는 100만원과 400만원을 기준으로 20%와 80%가 표시됩니다. 끄면 두 종목 모두 50%입니다. 스위치는 섹터 상세의 평가액, 목표 대비 상태, 도넛 차트, 보유 종목과 비교표의 모든 탭에만 적용됩니다. 저장한 기여율, 섹터 목록, 대시보드와 경고는 그대로 유지됩니다.

시총과 ETF 자료는 [공개 출처](server/README.md#섹터-비교-자료)에서 조회합니다. 해당 섹터의 투자 기준과 가까운 ETF를 조사하려면 MCP의 [`find_sector_etfs` 프롬프트](docs/mcp.md#find_sector_etfs)에 섹터 이름을 입력하세요.

## MCP

연결한 앱을 선택하고 **“처음인데 뭐부터 해야 해?”** 또는 **“투자 전략 설정을 이어서 도와줘”**라고 요청하세요. MCP 프롬프트 메뉴가 있으면 [투자 전략 처음 설정하기 · 이어하기](docs/mcp.md#start_onboarding)를 선택해도 됩니다. [대화형 설정 안내](docs/mcp.md#투자-전략-처음-설정하기)에 따라 투자 철학과 섹터를 정하고, 비교용 ETF 후보를 한 번에 검토한 뒤 투자 방향 보고서를 받을 수 있습니다.

MCP 클라이언트에서 포트폴리오를 조회하고 종목(모니터링·목표)과 전략을 설정합니다. 기본 읽기 도구 12개와 쓰기 도구 9개(HTTP는 8개)를 제공하며 매매 기능은 없습니다.
가족 보유 수량과 요약은 연결별로 허용하면 읽기 도구 2개가 추가됩니다. 수동 토큰은 **설정 → MCP 토큰**에서 가족 조회를 체크하고 발급·재발급합니다. OAuth는 연결 승인 화면에서 체크하고 stdio는 `mcp --user <email> --family-read`로 실행합니다.
계좌 생성/삭제, 시세·환율·평가 기준일 직접 갱신, 보유 잔고 수량/평가액 직접 수정·삭제 같은 **사실(원장) 데이터 변경은 MCP에서 제공하지 않으며 REST API(`/api/accounts`, `/api/market-data`, `/api/holdings`)로 처리**합니다.

```bash
# Claude Code — 서버 실행 중일 때 (HTTP)
claude mcp add --transport http portfolio http://127.0.0.1:8000/mcp --header "Authorization: Bearer <token>"
```

| 도구 | 용도 |
|---|---|
| [`get_onboarding_status`](docs/mcp.md#get_onboarding_status) | 개인 전략 설정 진행 상황과 이어갈 단계 확인 |
| `list_my_positions` | 내 보유 종목별 합산 수량 |
| `list_family_positions`, `get_family_portfolio_summary` | 허용한 연결에서 본인을 포함한 가족 전체 수량과 내 전략 기준 요약 |
| `get_portfolio_summary`, `list_stocks`, `list_holdings`, `get_strategy`, `get_sector_change_history`, `list_accounts` | 조회 |
| `query_kb` | 설정 → 연동에서 등록한 키로 국내·해외 시세와 잔고 조회 |
| `list_etf_benchmarks`, `compare_sector_etf` | 국내·미국 상장 ETF 검색, 공개 편입 비중과 섹터의 보유·목표 비중 비교 |
| `preview_sector_allocation`, `apply_sector_allocation` | 섹터 내부 비중을 전체 목표로 환산하고 승인 후 반영 |
| `upsert_stocks`, `delete_stocks` | 모니터링·목표 종목 추가/분류/목표 수정, 미보유(보유 0) 종목 삭제 |
| `import_holdings_xlsx` | stdio에서 증권사 잔고 파일(XLSX, XLS, CSV)로 등록 계좌 잔고 자동 동기화 (`dry_run` 지원) |
| `upsert_asset_classes`, `upsert_sectors`, `upsert_sector_groups`, `delete_strategy_items`, `update_settings` | 목표·규칙 변경 (`valuation_date` 제외) |

stdio 연결, Claude Desktop 설정, 인자·응답 형식, 작업 흐름은 **[docs/mcp.md](docs/mcp.md)** 를 보세요.

## GraphQL & REST API

- **GraphQL (읽기 전용)**: `POST /api/graphql`, IDE는 <http://127.0.0.1:8000/api/graphiql>.
  원장 조회 쿼리 6개와 섹터 분석용 `sectorMarketCaps`, `etfBenchmarks`, `etfListings`, `sectorEtf`를 제공합니다.
- **REST 쓰기 API**: 사실 데이터와 설정 변경은 `/api/accounts`, `/api/market-data`, `/api/holdings`, `/api/stocks`, `/api/sectors/<id>/watchlist`, `/api/import-xlsx`, `/api/allocation/*`, `/api/strategy/*`, `/api/family/*`로 제공합니다 ([server/README.md 5.2](server/README.md#52-라우트)).

```bash
curl -s -X POST http://127.0.0.1:8000/api/graphql -H 'Content-Type: application/json' \
  -d '{"query":"{ summary { totalValue stockCount unheldStockCount alerts { level message } } }"}'
```

요청 방법, 타입, 예시 쿼리, 전체 스키마는 **[docs/graphql.md](docs/graphql.md)** 를 보세요.

## 데이터 규칙

- **공통 종목 정보, 개인별 설정, 계좌별 잔고**
  - `stock_master`는 표준명·티커·거래소, `stock_listings`는 상장 이력, `stock_aliases`는 증권사별·공통 별칭을 저장합니다. 일반 파일의 한글명은 개인 원장에 둡니다.
  - `portfolio_stock_sources`는 개인 원본·표시명과 대표 연결을, `portfolio_stock_mappings`는 계좌·통화별 표기와 확인 근거를 보존합니다. 같은 우선순위의 후보가 여러 개면 원본을 남기고 확인을 요청합니다.
  - `portfolio_stocks`는 원장별 모니터링·분류·목표 비중 관리 단위입니다. 섹터 배분은 같은 원장의 종목 ID에 연결됩니다. 계좌에 보유한 종목과 아직 매수하지 않은 관심 종목을 관리할 수 있습니다.
  - `delete_stocks`는 연결된 보유 주식이 0일 때만 성공합니다(보유 잔고가 남아 있으면 삭제 불가).
  - `holdings`는 증권 계좌별 실제 보유 잔고 원장(수량·가격·평가액·매입가·손익)입니다. 같은 종목을 여러 계좌에 보유하면 `holdings`에 계좌마다 행이 생기며, 같은 `stock_id`로 묶여 단일 종목 한도와 종목 목표 점검 시 자동 합산됩니다.
- **금액**: 보유 행은 보유 통화 기준 `market_value`를 저장하고, KRW 환산은 `fx_rates`(1 단위당 원)로 계산합니다.
  환율만 바꿔도 외화 자산의 원화 평가액이 따라 바뀝니다.
- **수량·가격**: `quantity`와 `price`가 모두 있으면 `market_value = quantity × price`로 자동 계산합니다.
  둘 중 하나라도 없으면 `market_value`를 직접 지정합니다(금, 펀드 등).
- **섹터 기여 비중**은 `equity` 종목에 지정합니다. 설정 → 자산배분 → 종목에서 여러 섹터를 추가하고 각각의 %를 입력할 수 있습니다.
  예를 들어 AI 60%, 전력망 30%로 지정한 1,000만원 종목은 AI에 600만원, 전력망에 300만원, 미분류에 100만원을 기여합니다.
  합계는 100% 이하여야 합니다. 기존 단일 섹터는 자동으로 100%로 이관되며 이후 비중을 변경하면 사유와 함께 이력에 남습니다.
- **계좌**: 보유 잔고는 증권 계좌(증권회사·계좌번호·종류: 종합/ISA/연금저축/CMA/금거래)별로 한 행입니다. 계좌 밖 자산(은행 예금 등)은 계좌 미지정으로 둡니다.
- **목표 금액**: 섹터 목표 금액 = 선택한 범위의 전체 평가액 × 위험자산 목표 비중 × 섹터 목표 비중 (문서 5.2의 공식).
- **상태값**: `ok`(허용 범위 내) · `over`/`under`(목표 ± 허용 범위 이탈) · `over_max`(점검 상한 초과).
  허용 범위는 항목별 `tolerance_pp`, 없으면 `settings.rebalance_band_pp`(기본 5%p).
- 자산군·섹터의 목표 합계는 100%와 차이가 있어도 저장되며 `warnings`와 대시보드 알림에 표시됩니다.

### 경고 규칙

`get_portfolio_summary`(MCP)와 `summary.alerts`(GraphQL)는 아래 조건에서 경고를 만듭니다. 위험 → 주의 → 참고 순으로 정렬합니다.

| 대상 | 조건 | 레벨 |
|---|---|---|
| 자산군 | 현재 비중이 목표 ± 허용 범위를 벗어남 | 주의 (warning) |
| 섹터 | 위험자산 내 비중이 점검 상한(`max_weight`) 초과 | 위험 (critical) |
| 섹터 | 목표 + 허용 범위 초과 → 신규 매수 제한 검토 | 주의 (warning) |
| 섹터 | 목표 − 허용 범위 미달 (부족액 표시) | 참고 (info) |
| 섹터 그룹 | 구성 섹터 합산 비중이 점검 상한 초과 → 집중위험 재검토 | 위험 (critical) |
| 종목 | 선택한 범위의 전체 대비 비중이 `single_holding_max_weight`(기본 30%) 초과 (같은 종목의 계좌별 행 합산) | 위험 (critical) |
| 종목 | 종목 목표 대비 `holding_rebalance_pp`(기본 5%p) 이상 초과 → 리밸런싱 검토 | 위험 (critical) |
| 종목 | 종목 목표 대비 `holding_buy_stop_pp`(기본 3%p) 이상 초과 → 신규 매수 중단 검토 | 주의 (warning) |
| 종목 | 종목 목표가 설정된 미보유 종목 또는 목표 대비 `holding_buy_stop_pp` 이상 부족 (목표 금액/부족액 표시) | 참고 (info) |
| 종목 | 섹터에 배정되지 않은 비중이 있는 주식 위험자산 | 주의 (warning) |
| 설정 | 자산군 또는 섹터 목표 합계가 100%가 아님 | 주의 (warning) |

- 상태 판정 순서: 점검 상한 초과(`over_max`) → 목표 + 허용 범위 초과(`over`) → 목표 − 허용 범위 미달(`under`) → 그 외 `ok`.
- 섹터 그룹은 상한 초과일 때만 경고를 만듭니다(목표 이탈은 상태값으로만 표시).
- 종목 목표 비중(`target_weight`)은 `stocks` 단위로 설정하며, 모든 계좌의 합산 비중과 비교해 점검합니다.

### 예제 데이터(seed)에 관한 주의

보고서에는 종목별 보유 수량과 소유자·계좌 구분이 없어서 다음처럼 넣었습니다. 실제 값으로 갱신하세요.

- 원화 평가액을 당시 환율(USD/KRW 1,363.6612, JPY/KRW 8.6039)로 나눠 보유 통화 평가액으로 저장 (수량 없음 → 가격 재평가 전 `quantity` 등록 필요)
- 소유자는 모두 `가족 합산`, 계좌는 모두 미지정 (계좌 등록 후 종목을 계좌별 행으로 나누는 방법은 [docs/mcp.md 7장](docs/mcp.md#7-자주-쓰는-작업-흐름))
- 섹터·자산군 합계에서 역산한 값: SOL AI반도체 ETF, Microsoft, Generate Biomedicines, 단기채 펀드, 원화 현금
- 개별 금액을 알 수 없어 합쳐 둔 항목: `Clearway Energy + FirstEnergy`, `D-Wave + Rigetti`

합계는 보고서와 1원 이내로 일치합니다(가족 전체 74,728,665원, 위험자산 64,841,318원).

## 구조

```
example/   자산배분 전략 문서 (seed 데이터의 출처)
docs/      MCP·GraphQL API 문서
GPTPlugin/ ChatGPT 플러그인, 투자 전략 설정 스킬과 패키지 빌드
server/    Rust 서버 — Rocket + SeaORM(SQLite / MySQL) + async-graphql + MCP
web/       React + Vite + TypeScript 대시보드 (원장 조회와 섹터별 비교 자료를 분리해 로드)
k8s/       Docker 이미지, Kubernetes 배포 매니페스트, 운영 스크립트
```

서버 모듈 구성과 DB 스키마는 [server/README.md](server/README.md#5-코드-구조), 대시보드 구조는 [web/README.md](web/README.md#3-디렉터리-구조)에 있습니다.
