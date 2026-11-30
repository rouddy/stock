# MCP 서버

포트폴리오 데이터를 MCP(Model Context Protocol) 클라이언트(Claude Code, Claude Desktop 등)에서
조회하고 재설정하기 위한 서버 문서입니다. 계산 규칙(상태값, 경고, 목표 금액)은 [README의 데이터 규칙](../README.md#데이터-규칙)을,
대시보드용 읽기 API는 [GraphQL 문서](graphql.md)를 참고하세요.

- [1. 개요](#1-개요)
- [2. 연결하기](#2-연결하기)
- [3. 전송 방식](#3-전송-방식)
- [4. JSON-RPC 처리 규칙](#4-json-rpc-처리-규칙)
- [5. 응답 값 규칙](#5-응답-값-규칙)
- [6. 도구 레퍼런스](#6-도구-레퍼런스)
- [7. 자주 쓰는 작업 흐름](#7-자주-쓰는-작업-흐름)
- [8. 구현 메모](#8-구현-메모)

## 1. 개요

- **도구(tools)만 제공합니다.** resources, prompts, sampling 같은 다른 MCP 기능은 없습니다.
- **실제 매매·주문 기능은 없습니다.** 보유 내역과 목표를 저장하고 비중을 계산할 뿐입니다.
- 읽기 도구 5개와 쓰기 도구 11개가 있습니다. 쓰기 도구는 호출 하나가 하나의 DB 트랜잭션이라, 중간에 실패하면 그 호출의 변경이 모두 취소됩니다.
- 세션을 쓰지 않습니다(stateless). 요청마다 독립적으로 처리합니다.

| 전송 방식 | 주소 / 실행 | 언제 쓰나 |
|---|---|---|
| Streamable HTTP | `POST http://127.0.0.1:8000/mcp` | 웹 서버(`stock-portfolio serve`)를 띄워 둔 상태에서 연결할 때 |
| stdio | `stock-portfolio mcp --db <절대경로>` | 서버 없이 클라이언트가 프로세스를 직접 실행할 때 (Claude Desktop 등) |

지원 프로토콜 버전은 `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`입니다.
클라이언트가 `initialize`에서 이 중 하나를 요청하면 그 버전으로 응답하고, 그 밖의 버전을 요청하면 `2025-11-25`로 응답합니다.

## 2. 연결하기

### 2.1 Claude Code

```bash
# HTTP — 서버가 실행 중이어야 함 (server/ 에서 cargo run)
claude mcp add --transport http portfolio http://127.0.0.1:8000/mcp

# HTTP + 토큰 (Rocket.toml에 mcp_token을 설정한 경우)
claude mcp add --transport http portfolio http://127.0.0.1:8000/mcp \
  --header "Authorization: Bearer <token>"

# stdio — 서버 없이 DB 파일을 직접 사용 (경로는 반드시 절대 경로)
cd server && cargo build --release
claude mcp add portfolio -- /절대경로/stock/server/target/release/stock-portfolio \
  mcp --db /절대경로/stock/server/data/portfolio.db
```

등록 후 Claude Code에서 `/mcp`로 연결 상태와 도구 목록을 확인할 수 있습니다.

### 2.2 Claude Desktop

`claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "portfolio": {
      "command": "/절대경로/stock/server/target/release/stock-portfolio",
      "args": ["mcp", "--db", "/절대경로/stock/server/data/portfolio.db"]
    }
  }
}
```

Claude Desktop은 작업 디렉터리를 정해 주지 않으므로 `--db`를 빼면 엉뚱한 위치에 새 DB가 생깁니다.

### 2.3 MCP Inspector로 테스트

```bash
npx @modelcontextprotocol/inspector
```

Transport를 **Streamable HTTP**로, URL을 `http://127.0.0.1:8000/mcp`로 지정합니다.
Inspector는 `http://localhost:6274`에서 실행되며 localhost Origin이라 허용됩니다([3.2](#32-인증과-origin-검사) 참고).
stdio로 테스트하려면 Command에 실행 파일 경로를, Arguments에 `mcp --db <절대경로>`를 넣습니다.

### 2.4 curl로 직접 호출

```bash
# 초기화
curl -s -X POST http://127.0.0.1:8000/mcp -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"1"}}}'

# 도구 목록
curl -s -X POST http://127.0.0.1:8000/mcp -d '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'

# 도구 호출
curl -s -X POST http://127.0.0.1:8000/mcp \
  -d '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_holdings","arguments":{"sector":"Energy"}}}'
```

세션이 없으므로 `initialize` 없이 바로 `tools/call`을 보내도 동작합니다.

## 3. 전송 방식

### 3.1 Streamable HTTP (`/mcp`)

| 요청 | 응답 |
|---|---|
| `POST` + 요청(id 있음) | `200`, `Content-Type: application/json`, JSON-RPC 응답 1개 |
| `POST` + 알림(id 없음) 또는 클라이언트 응답만 | `202 Accepted`, 본문 없음 |
| `POST` + 배치(JSON 배열) | `200`, 응답 배열 (알림은 응답에서 빠짐, 전부 알림이면 `202`) |
| `GET` | `405` — 서버 → 클라이언트 SSE 스트림은 제공하지 않음 |
| `DELETE` | `405` — 세션이 없으므로 종료할 것도 없음 |

- 요청 본문은 최대 4 MiB입니다. 넘으면 `413`을 응답합니다.
- 응답은 항상 JSON 한 번에 돌려주며 SSE(`text/event-stream`)는 쓰지 않습니다.
- `Mcp-Session-Id` 헤더는 발급하지 않고, `MCP-Protocol-Version` 헤더도 검사하지 않습니다.
- `Content-Type` 헤더는 검사하지 않습니다(본문을 직접 JSON으로 파싱).

### 3.2 인증과 Origin 검사

| 설정 ([server/Rocket.toml](../server/Rocket.toml)) | 환경 변수 | 동작 |
|---|---|---|
| `mcp_token = "..."` | `ROCKET_MCP_TOKEN` | `Authorization: Bearer <token>`이 없거나 다르면 `401` |
| `mcp_allowed_origins = ["https://..."]` | `ROCKET_MCP_ALLOWED_ORIGINS='["https://..."]'` | localhost 외에 허용할 브라우저 Origin (정확히 일치) |

- **Origin 검사**(DNS rebinding 방지): `Origin` 헤더가 있는 요청은 호스트가 `localhost`, `127.0.0.1`, `[::1]`(포트 무관)이거나
  `mcp_allowed_origins`에 있을 때만 받고, 아니면 `403`을 응답합니다. CLI 클라이언트처럼 `Origin`을 보내지 않으면 검사하지 않습니다.
- 토큰을 설정하지 않으면 서버 시작 시 경고 로그를 남기고 `/mcp`를 인증 없이 엽니다. 기본 바인드가 `127.0.0.1`이라 같은 컴퓨터에서만 접근할 수 있습니다.
- **`address = "0.0.0.0"` 등으로 외부에 노출할 때는 반드시 `mcp_token`을 설정하세요.** 토큰이 없으면 네트워크의 누구나 데이터를 바꾸고 지울 수 있습니다.
  GraphQL(`/api/graphql`)은 읽기 전용이지만 인증이 없으므로, 외부 노출 시에는 리버스 프록시에서 접근을 제한하세요.
- 토큰 비교는 상수 시간 비교를 씁니다. 토큰은 TLS 없이 평문으로 전달되므로, 외부망에서는 HTTPS 리버스 프록시 뒤에 두세요.

### 3.3 stdio

- 표준 입력에서 **한 줄에 JSON-RPC 메시지 하나**를 읽고, 응답도 한 줄에 하나씩 표준 출력에 씁니다. 빈 줄은 무시합니다.
- 로그는 모두 표준 에러로 나갑니다(stdout에는 MCP 메시지만 나감).
- 표준 입력이 닫히면(EOF) 프로세스가 끝납니다.
- `Rocket.toml`을 현재 디렉터리와 상위 디렉터리에서 찾고, `database_path`는 실행 위치 기준 상대 경로입니다. 클라이언트가 띄우는 프로세스는 작업 디렉터리가 정해져 있지 않으므로 **`--db`에 절대 경로를 주세요.**
- 웹 서버와 stdio 프로세스가 같은 DB 파일을 동시에 열어도 됩니다. SQLite WAL 모드와 busy_timeout(5초)으로 동시 접근을 처리합니다. 대시보드는 30초마다 다시 읽으므로 stdio로 바꾼 내용도 곧 화면에 반영됩니다.

## 4. JSON-RPC 처리 규칙

| method | 처리 |
|---|---|
| `initialize` | 프로토콜 버전 협상, `capabilities: { tools: { listChanged: false } }`, `serverInfo`, `instructions`(사용 안내문) 응답 |
| `ping` | `{}` |
| `tools/list` | 도구 15개의 이름·제목·설명·입력 스키마(JSON Schema)·annotations |
| `tools/call` | 도구 실행 ([6장](#6-도구-레퍼런스)) |
| `resources/list`, `resources/templates/list`, `prompts/list` | 빈 목록 (광고하지 않지만 일부 클라이언트가 호출하므로) |
| `notifications/*` 등 id 없는 메시지 | 처리 없이 무시 |
| 그 밖의 method | `-32601 Method not found` |

**JSON-RPC 오류 코드**

| 코드 | 상황 |
|---|---|
| `-32700` | JSON 파싱 실패 (`id: null`) |
| `-32600` | 객체가 아니거나 `method`가 없는 메시지, 빈 배치 |
| `-32601` | 지원하지 않는 method |
| `-32602` | `tools/call`에 `params.name`이 없거나 알 수 없는 도구 이름 |

**도구 실행 오류는 JSON-RPC 오류가 아닙니다.** 인자 검증 실패, 존재하지 않는 id·섹터, 제약 위반 등은
`result.isError: true`와 `"오류: ..."` 텍스트로 돌려줍니다. 모델이 메시지를 읽고 인자를 고쳐 다시 호출할 수 있게 하기 위해서입니다.
배열 인자 처리 중 실패하면 메시지 앞에 위치가 붙습니다.

```json
{
  "jsonrpc": "2.0", "id": 5,
  "result": {
    "content": [{ "type": "text", "text": "오류: holdings[0] (id=10) 처리 실패: 기존 종목의 주 섹터를 바꾸려면 sector_change_reason(변경 사유)이 필요합니다" }],
    "isError": true
  }
}
```

정상 결과는 `content[0].text`에 **압축된 JSON 문자열** 하나로 들어갑니다(`structuredContent`는 쓰지 않음).

```json
{ "jsonrpc": "2.0", "id": 3, "result": { "content": [{ "type": "text", "text": "{\"count\":1,\"holdings\":[...]}" }], "isError": false } }
```

## 5. 응답 값 규칙

| 항목 | 규칙 |
|---|---|
| 키 이름 | snake_case (GraphQL은 같은 값을 camelCase로 돌려줌) |
| 원화 금액 | `value_krw`, `current_value`, `target_value`, `gap_value`, `total_value` 등 — **원 단위 반올림** |
| 보유 통화 금액 | `market_value`, `price` — 반올림하지 않은 원래 값 (USD, JPY 등) |
| 비중 | `weight`, `current_weight`, `weight_in_equity` 등 — **% 단위(0~100), 소수 둘째 자리 반올림** |
| 차이 | `diff_pp` = 현재 − 목표 (%p), `gap_value` = 목표 금액 − 현재 금액 (**양수면 부족, 음수면 초과**) |
| 상태 `status` | `ok` · `over` · `under` · `over_max` ([README](../README.md#데이터-규칙)) |
| 경고 `level` | `critical` · `warning` · `info` (이 순서로 정렬) |
| 경고 `scope` | `asset_class` · `sector` · `sector_group` · `holding` · `config` |
| 날짜 | `YYYY-MM-DD` (`valuation_date`, `strategy_revised_at`) |
| 시각 | UTC `YYYY-MM-DD HH:MM:SS` (`updated_at`, `changed_at`) |

**입력의 null과 생략은 다릅니다.** 쓰기 도구에서 필드를 **생략하면 기존 값 유지**, **`null`을 보내면 값을 비웁니다**
(nullable로 표시된 필드만 해당). 예: `{"id": 3, "target_weight": null}`은 종목 목표 비중만 지웁니다.

## 6. 도구 레퍼런스

| 도구 | 종류 | annotations | 요약 |
|---|---|---|---|
| [`get_portfolio_summary`](#get_portfolio_summary) | 읽기 | readOnly | 현재 상태 전체 계산 결과 |
| [`list_holdings`](#list_holdings) | 읽기 | readOnly | 종목 목록 + 필터 |
| [`get_strategy`](#get_strategy) | 읽기 | readOnly | 목표 설정, 환율, 규칙, 전략 메모 |
| [`get_sector_change_history`](#get_sector_change_history) | 읽기 | readOnly | 주 섹터 변경 이력 |
| [`list_accounts`](#list_accounts) | 읽기 | readOnly | 증권 계좌 목록 + 계좌별 평가액 |
| [`upsert_holdings`](#upsert_holdings) | 쓰기 | — | 종목 추가/수정 |
| [`delete_holdings`](#delete_holdings) | 쓰기 | destructive, idempotent | 종목 삭제 |
| [`upsert_accounts`](#upsert_accounts) | 쓰기 | idempotent | 증권 계좌 추가/수정 |
| [`delete_accounts`](#delete_accounts) | 쓰기 | destructive, idempotent | 증권 계좌 삭제 |
| [`update_market_data`](#update_market_data) | 쓰기 | idempotent | 환율·가격·평가 기준일 |
| [`upsert_asset_classes`](#upsert_asset_classes) | 쓰기 | idempotent | 자산군 목표 |
| [`upsert_sectors`](#upsert_sectors) | 쓰기 | idempotent | 주 섹터 목표 |
| [`upsert_sector_groups`](#upsert_sector_groups) | 쓰기 | idempotent | 섹터 합산 점검 그룹 |
| [`delete_strategy_items`](#delete_strategy_items) | 쓰기 | destructive, idempotent | 자산군·섹터·그룹 삭제 |
| [`update_settings`](#update_settings) | 쓰기 | idempotent | 제목, 기준일, 한도 규칙, 메모 |
| [`import_holdings_xlsx`](#import_holdings_xlsx) | 쓰기 | destructive | 증권사 엑셀(.xlsx) 파일로 계좌별 보유종목 일괄 가져오기·덮어쓰기 |

모든 도구에 `openWorldHint: false`(외부 시스템과 통신하지 않음)가 붙어 있습니다.

### get_portfolio_summary

현재 포트폴리오 상태를 계산해 돌려줍니다. 인자는 없습니다.

| 필드 | 설명 |
|---|---|
| `settings` | 설정·한도 규칙·전략 메모 ([update_settings](#update_settings)의 필드와 같음) |
| `fx_rates[]` | `currency`, `rate`(1 단위당 KRW), `updated_at` |
| `total_value` / `equity_value` | 가족 전체 / 주식 위험자산 원화 평가액 |
| `holding_count` | 종목 행 수 (같은 종목을 여러 계좌에 나눠 보유하면 계좌마다 1개) |
| `asset_classes[]` | 자산군별 현재 vs 목표 (아래) |
| `asset_class_target_sum` / `sector_target_sum` | 목표 비중 합계 (100이 아니면 `config` 경고) |
| `sectors[]` | 주 섹터별 현재 vs 목표 (아래) |
| `unclassified_equity_value` | 주 섹터가 없는 주식 위험자산 금액 |
| `sector_groups[]` | 섹터 그룹 합산 점검 (아래) |
| `owners[]` | `owner`, `value`, `weight` — 소유자별 합계 |
| `accounts[]` | 계좌별 합계 — [list_accounts](#list_accounts)의 `accounts[]`와 같음 |
| `unassigned_account_value` | 계좌가 지정되지 않은 종목 금액 |
| `exposures[]` / `strategy_tags[]` | `tag`, `value`, `weight`, `holdings[]` — 태그별 합계 (한 종목이 여러 태그에 들어가므로 합이 100%가 아님) |
| `top_holdings[]` | 상위 10개 종목 `id`, `holding_ids[]`, `name`, `sector`, `value_krw`, `weight` — **같은 종목의 계좌별 행을 합산** ([종목 합산](#종목-합산-규칙)) |
| `alerts[]` | `level`, `scope`, `subject`, `message` — 생성 규칙은 [README](../README.md#경고-규칙) |

`asset_classes[]` 항목:

| 필드 | 설명 |
|---|---|
| `code`, `name` | 자산군 코드와 이름 |
| `current_value`, `current_weight` | 현재 금액, 가족 전체 대비 비중 |
| `target_weight`, `target_value` | 목표 비중, 목표 금액(= 가족 전체 × 목표 비중) |
| `gap_value`, `diff_pp` | 목표까지 남은 금액, 비중 차이 |
| `tolerance_pp`, `status` | 적용된 허용 범위, 상태 |

`sectors[]` 항목:

| 필드 | 설명 |
|---|---|
| `id`, `name`, `description` | 섹터 정보 |
| `current_value` | 현재 금액 |
| `weight_in_equity` / `weight_in_total` | 위험자산 내 비중 / 가족 전체 대비 비중 |
| `target_weight` | 위험자산 내 목표(%) |
| `target_weight_in_total` | 가족 전체 기준 목표(%) = 위험자산 목표 × 섹터 목표 |
| `target_value`, `gap_value`, `diff_pp` | 목표 금액(= 가족 전체 × 위험자산 목표 × 섹터 목표), 목표까지 금액, 비중 차이 |
| `max_weight`, `tolerance_pp`, `status` | 점검 상한, 허용 범위, 상태 |
| `holdings[]` | 이 섹터에 속한 종목 이름 (여러 계좌에 있어도 한 번만) |

`sector_groups[]` 항목: `id`, `name`, `description`, `sectors[]`, `current_value`, `weight_in_equity`(구성 섹터 합), `target_weight`, `max_weight`, `status`.

응답 일부:

```json
{
  "total_value": 74728665.0,
  "asset_classes": [
    { "code": "equity", "name": "주식 위험자산", "current_value": 64841318.0, "current_weight": 86.77,
      "target_weight": 80.0, "target_value": 59782932.0, "gap_value": -5058386.0, "diff_pp": 6.77,
      "tolerance_pp": 5.0, "status": "over" }
  ],
  "sector_groups": [
    { "id": 1, "name": "AI 합산 (Infrastructure + Companies)", "sectors": ["AI Infrastructure", "AI Companies & Platforms"],
      "weight_in_equity": 65.32, "target_weight": 46.0, "max_weight": 51.0, "status": "over_max" }
  ],
  "alerts": [
    { "level": "critical", "scope": "holding", "subject": "NVIDIA",
      "message": "NVIDIA 가족 전체 비중 37.46% — 단일 종목 한도 30% 초과, 신규 매수 제한 검토" }
  ]
}
```

### list_holdings

종목을 원화 평가액 내림차순으로 돌려줍니다.

| 인자 | 타입 | 설명 |
|---|---|---|
| `asset_class` | string | 자산군 코드가 **정확히 일치**하는 종목만 (대소문자 무시) |
| `sector` | string | 주 섹터 이름이 정확히 일치하는 종목만 (대소문자 무시) |
| `owner` | string | 소유자가 정확히 일치하는 종목만 |
| `account_id` | integer | 이 계좌의 종목만 |
| `account_type` | string | 계좌 종류가 일치하는 종목만. 코드(`isa`) 또는 이름(`ISA`, `연금저축`). 알 수 없는 값이면 결과 없음 |
| `query` | string | 종목명·티커·메모에 **부분 일치**하는 종목만 |

모든 인자는 선택이며, 여러 개를 주면 모두 만족하는 종목만 돌려줍니다.

응답: `count`, `total_value_krw`(필터 결과 합계), `holdings[]`. 종목은 **계좌별 한 행**이며 필드는 다음과 같습니다.

| 필드 | 설명 |
|---|---|
| `id`, `name`, `symbol`, `owner`, `note` | 기본 정보 |
| `account_id`, `account`, `account_type` | 보유 계좌 id, 표시 이름(`미래에셋증권 ISA 123-45-678901`), 종류 코드. 계좌 미지정이면 모두 `null` |
| `asset_class`, `asset_class_name`, `sector` | 분류 (`sector`는 equity만) |
| `currency`, `quantity`, `price`, `market_value` | 보유 통화 기준 값 (`quantity`·`price`는 없을 수 있음) |
| `fx_rate`, `value_krw` | 적용 환율, 원화 평가액 |
| `weight`, `weight_in_equity` | 가족 전체 대비, 위험자산 내 비중 |
| `target_weight`, `diff_pp` | 종목 목표 비중과 차이 (설정한 경우만) |
| `exposures[]`, `strategy_tags[]` | 보조 노출, 전략 태그 |
| `cost_basis`, `purchase_amount` | 매입단가, 매입금액 (보유 통화 기준) |
| `unrealized_gain`, `unrealized_gain_krw` | 평가손익 (보유 통화 기준 / 원화 환산) |
| `return_rate` | 수익률 (%) |
| `updated_at` | 마지막 수정 시각(UTC) |

```json
// arguments: {"sector": "Energy"}
{
  "count": 1, "total_value_krw": 1449640.0,
  "holdings": [{
    "id": 15, "name": "Chevron", "symbol": "CVX", "owner": "가족 합산",
    "account_id": null, "account": null, "account_type": null,
    "asset_class": "equity", "asset_class_name": "주식 위험자산", "sector": "Energy",
    "currency": "USD", "quantity": null, "price": null, "market_value": 1063.0499716498496,
    "fx_rate": 1363.6612, "value_krw": 1449640.0, "weight": 1.94, "weight_in_equity": 2.24,
    "target_weight": null, "diff_pp": null, "exposures": [], "strategy_tags": [], "note": null,
    "updated_at": "2026-11-11 12:38:50"
  }]
}
```

### get_strategy

목표 설정 전체를 돌려줍니다. 인자는 없습니다. 투자 판단을 돕기 전에 `settings.notes`의 전략 원칙을 먼저 확인하도록
`initialize`의 `instructions`에 안내되어 있습니다.

| 필드 | 설명 |
|---|---|
| `settings` | 설정·한도 규칙·전략 메모 |
| `fx_rates[]` | 환율 |
| `asset_classes[]` | `code`, `name`, `target_weight`, `tolerance_pp`, `sort_order` |
| `asset_class_target_sum` | 자산군 목표 합계 |
| `sectors[]` | `id`, `name`, `description`, `target_weight`, `max_weight`, `tolerance_pp`, `sort_order` |
| `sector_target_sum` | 섹터 목표 합계 |
| `sector_groups[]` | `id`, `name`, `description`, `sectors[]`, `target_weight`, `max_weight` |

### get_sector_change_history

주 섹터 변경 이력을 최신순으로 돌려줍니다.

| 인자 | 타입 | 기본값 | 설명 |
|---|---|---|---|
| `holding_id` | integer | — | 특정 종목만 |
| `limit` | integer | 50 | 1~500 (범위를 벗어나면 잘라서 적용) |

응답: `changes[]` — `id`, `holding_id`, `holding_name`, `from_sector`, `to_sector`(미분류면 `null`), `reason`, `changed_at`(UTC).
종목을 삭제해도 이력은 남습니다. 이력은 종목 행 단위라, 여러 계좌에 나눠 둔 종목의 섹터를 바꾸면 행마다 하나씩 남습니다.

### list_accounts

등록된 증권 계좌를 원화 평가액 내림차순으로 돌려줍니다(종목이 없는 계좌 포함). 인자는 없습니다.
[upsert_holdings](#upsert_holdings)의 `account_id`에는 여기의 `id`를 씁니다.

응답: `accounts[]`, `unassigned_account_value`(계좌 미지정 종목 금액). 계좌 필드:

| 필드 | 설명 |
|---|---|
| `id` | 계좌 id |
| `company` | 증권회사 |
| `account_number` | 계좌번호 (입력한 형식 그대로) |
| `account_type`, `account_type_name` | 계좌 종류 코드와 이름 (아래 표) |
| `updated_at` | 마지막 수정 시각(UTC) |
| `holding_count`, `value`, `weight` | 이 계좌의 종목 행 수, 원화 평가액, 가족 전체 대비 비중 |

| `account_type` | 이름 |
|---|---|
| `general` | 종합 |
| `isa` | ISA |
| `pension_savings` | 연금저축 |
| `cma` | CMA |
| `gold` | 금거래 |

```json
{
  "accounts": [
    { "id": 1, "company": "미래에셋증권", "account_number": "123-45-678901", "account_type": "isa",
      "account_type_name": "ISA", "updated_at": "2026-11-25 01:02:03",
      "holding_count": 3, "value": 18250000.0, "weight": 24.42 }
  ],
  "unassigned_account_value": 56478665.0
}
```

### upsert_holdings

종목을 추가하거나 수정합니다. 여러 건을 한 번에 보낼 수 있고 **전부 한 트랜잭션**입니다(하나라도 실패하면 아무것도 저장되지 않음).

| 필드 | 타입 | 새 종목 | 설명 |
|---|---|---|---|
| `id` | integer | — | 있으면 해당 종목 수정, 없으면 새로 생성 |
| `name` | string | **필수** | 종목명 |
| `symbol` | string \| null | | 티커 (예: `NVDA`, `005930.KS`, `7974.T`). **대문자로 저장** |
| `owner` | string | 기본 `가족` | 소유자 (예: `본인`, `배우자`) |
| `account_id` | integer \| null | 기본 `null` | 보유 계좌 id ([list_accounts](#list_accounts)). `null` = 계좌 미지정(은행 예금·실물 금 등) |
| `asset_class` | string | **필수** | 자산군 코드 (`equity`, `cash`, `gold`, `bond` 또는 추가한 코드) |
| `sector` | string \| null | | 주 섹터 이름 (equity만, 대소문자 무시) |
| `currency` | string | 기본 `KRW` | 3자리 통화 코드. **환율이 등록된 통화만** |
| `quantity` | number \| null | | 보유 수량 (0 이상) |
| `price` | number \| null | | 보유 통화 기준 1단위 가격 (0 이상) |
| `market_value` | number | `quantity`+`price` 없으면 **필수** | 보유 통화 기준 평가액 |
| `target_weight` | number \| null | | 종목 목표 비중(가족 전체 대비 %, 0~100). 같은 종목의 행끼리 **합산**해 점검 |
| `exposures` | string[] | | 보조 노출 태그. **보내면 전체 교체** (공백 제거, 중복 제거) |
| `strategy_tags` | string[] | | 전략 태그. 보내면 전체 교체 |
| `cost_basis` | number \| null | | 매입단가 (보유 통화 기준) |
| `purchase_amount` | number \| null | | 매입금액 (보유 통화 기준) |
| `unrealized_gain` | number \| null | | 평가손익 (보유 통화 기준) |
| `return_rate` | number \| null | | 수익률 (%) |
| `note` | string \| null | | 분류 이유·메모 |
| `sector_change_reason` | string | | 기존 종목의 주 섹터를 바꿀 때 **필수** |

규칙:

- **수정은 보낸 필드만 바뀝니다.** `{"id": 1, "owner": "본인"}`은 소유자만 바꿉니다.
- **평가액**: 수정 후 `quantity`와 `price`가 모두 있으면 `market_value = quantity × price`로 다시 계산합니다.
  이때 `market_value`를 함께 보냈는데 계산값과 다르면 무시하고 `warnings`에 알립니다.
  평가액을 직접 지정하려면 `quantity`나 `price`를 `null`로 보내세요(금·펀드처럼 수량이 의미 없는 자산).
- **주 섹터**: `asset_class`가 `equity`인 종목만 가질 수 있습니다. 다른 자산군 종목에 섹터를 주면 오류이고,
  자산군을 equity가 아닌 것으로 바꾸면 섹터가 자동으로 비워집니다. equity인데 섹터가 없으면 저장은 되지만
  `warnings`와 경고에 '미분류'로 나옵니다.
- **섹터 변경 이력**: 기존 종목의 주 섹터가 바뀌면(자산군 변경으로 비워지는 경우 포함) `sector_change_reason`이 필수이고,
  변경 전후 섹터·사유·시각이 이력에 남습니다(전략 문서 3.4의 규칙).
- 새 종목에는 `name`, `asset_class`, 그리고 `market_value`나 `quantity`+`price`가 필요합니다.
- **계좌**: 종목은 계좌별로 한 행입니다. 같은 종목을 여러 계좌에 보유하면 계좌마다 새 종목으로 만들고 `symbol`을 같게 넣으세요
  (티커가 없으면 `name`을 같게). 없는 `account_id`는 오류입니다.
- 저장 후 같은 종목의 다른 행을 찾아 다음 경우 `warnings`에 알립니다(저장은 됨).
  같은 계좌에 같은 종목이 이미 있음(중복 입력 의심), 자산군이나 주 섹터가 다른 행과 다름(섹터 비중은 행마다 집계되므로 맞춰야 함).

#### 종목 합산 규칙

같은 종목을 여러 계좌에 나눠 보유하면 **티커(`symbol`)가 같은 행**, 티커가 없으면 **종목명이 같은 행**(대소문자 무시)을 한 종목으로 봅니다.

| 계산 | 행별 / 합산 |
|---|---|
| 자산군·주 섹터·태그·소유자·계좌별 합계 | 행별 금액을 더함 (결과는 같음) |
| 단일 종목 한도(`single_holding_max_weight`) 경고 | **합산** 비중으로 판단. 메시지에 `(보유 N건 합산)` 표시 |
| 종목 목표(`target_weight`) 경고 | **합산** 비중 vs 행별 목표의 **합**. 종목 전체 목표는 한 행에만 넣으세요 |
| `top_holdings` | **합산**. `id`는 평가액이 가장 큰 행, `holding_ids`는 합친 행 전체 |
| `list_holdings`의 `weight`, `diff_pp` | 행별 (그 행의 비중, 그 행의 목표 대비) |

응답: `saved[]`(저장된 종목, [list_holdings](#list_holdings)와 같은 필드), `warnings[]`.

```jsonc
// 새 종목
{"holdings": [{"name": "VOO", "symbol": "voo", "owner": "본인", "asset_class": "equity",
               "sector": "Broad Market", "currency": "USD", "quantity": 2, "price": 600}]}
// → saved[0]: {"id": 33, "symbol": "VOO", "market_value": 1200.0, "value_krw": 1636393.0, "weight": 2.14, ...}

// 수량 등록 (seed 데이터는 수량이 없음)
{"holdings": [{"id": 1, "quantity": 150, "price": 136.5}]}

// 주 섹터 변경
{"holdings": [{"id": 26, "sector": "Mobility", "sector_change_reason": "자동차·모빌리티 섹터 신설"}]}

// 종목 목표 비중 지우기
{"holdings": [{"id": 1, "target_weight": null}]}

// 같은 종목을 다른 계좌에 추가 (기존 id=1 NVIDIA는 account_id=1)
{"holdings": [{"name": "NVIDIA", "symbol": "NVDA", "account_id": 2, "asset_class": "equity",
               "sector": "AI Infrastructure", "currency": "USD", "quantity": 20, "price": 136.5}]}
```

### delete_holdings

| 인자 | 타입 | 설명 |
|---|---|---|
| `ids` | integer[] | **필수**, 1개 이상 |

전량 매도·이관 등으로 더 이상 보유하지 않는 종목을 지웁니다. 없는 id가 하나라도 있으면 전체가 취소됩니다.
응답: `deleted[]` — `"VOO (id=33)"` 형식. 섹터 변경 이력은 남습니다.

### upsert_accounts

증권 계좌를 추가하거나 수정합니다. 여러 건을 한 트랜잭션으로 처리합니다.

| 필드 | 타입 | 새 계좌 | 설명 |
|---|---|---|---|
| `id` | integer | — | 있으면 해당 계좌 수정 |
| `company` | string | **필수** | 증권회사 (예: `미래에셋증권`) |
| `account_number` | string | **필수** | 계좌번호. 입력한 형식 그대로 저장 (영문·숫자가 하나 이상 있어야 함) |
| `account_type` | string | **필수** | `general`(종합) · `isa`(ISA) · `pension_savings`(연금저축) · `cma`(CMA) · `gold`(금거래). 한글 이름도 받음 |

- **같은 계좌 판단**: 증권회사(영문 대소문자 무시)와 계좌번호(하이픈·공백 무시)가 같으면 같은 계좌입니다.
  `123-45-678901`과 `12345678901`은 같은 계좌입니다.
- `id`가 없으면 같은 계좌를 찾아 **수정**하고(이때 저장된 표기는 그대로, 보낸 `account_type`만 반영), 없으면 새로 만듭니다.
  그래서 같은 요청을 여러 번 보내도 계좌가 하나만 생깁니다.
- `id`로 증권회사·계좌번호를 바꿀 때 다른 계좌와 같아지면 오류입니다.

응답: `saved[]` — [list_accounts](#list_accounts)와 같은 필드.

```jsonc
{"accounts": [
  {"company": "미래에셋증권", "account_number": "123-45-678901", "account_type": "isa"},
  {"company": "키움증권", "account_number": "5555-1234", "account_type": "연금저축"}
]}
// 계좌 종류만 변경
{"accounts": [{"id": 2, "account_type": "general"}]}
```

### delete_accounts

| 인자 | 타입 | 설명 |
|---|---|---|
| `ids` | integer[] | **필수**, 1개 이상 |

**종목이 남아 있는 계좌는 지울 수 없습니다.** 먼저 [upsert_holdings](#upsert_holdings)로 종목의 `account_id`를 다른 계좌로 바꾸거나 `null`로 비우세요.
없는 id가 하나라도 있으면 전체가 취소됩니다. 응답: `deleted[]` — `"키움증권 연금저축 5555-1234 (id=2)"` 형식.

### update_market_data

정기 재평가용입니다. 환율, 가격, 평가 기준일을 한 트랜잭션으로 갱신합니다. 모든 인자는 선택입니다.

| 인자 | 타입 | 설명 |
|---|---|---|
| `valuation_date` | string | 평가 기준일 `YYYY-MM-DD` (실재하는 날짜만) |
| `fx_rates` | object | `{"USD": 1380, "JPY": 8.6}` — 1 단위당 KRW, 0보다 커야 함. **없는 통화는 새로 등록**. KRW는 항상 1 |
| `prices` | array | `[{"id": 1, "price": 150}, {"symbol": "NVDA", "price": 150}]` — 보유 통화 기준 가격 |

- `prices` 항목은 `id`나 `symbol` 중 하나로 지정합니다. **`symbol`은 같은 티커의 모든 종목**(예: 여러 계좌·본인·배우자 보유분)에 적용됩니다.
- **`quantity`가 등록된 종목만** `market_value = quantity × price`로 재평가됩니다. 수량이 없는 종목은 저장하지 않고
  `status: "skipped"`로 보고합니다. 수량이 없는 자산은 [upsert_holdings](#upsert_holdings)로 `market_value`를 직접 바꾸세요.
- 없는 id·symbol이 있으면 전체가 취소됩니다.
- 환율이 바뀌면 그 통화로 저장된 모든 종목의 원화 평가액이 따라 바뀝니다.

```json
// arguments
{"valuation_date": "2026-11-20", "fx_rates": {"USD": 1380},
 "prices": [{"symbol": "VOO", "price": 610}, {"symbol": "NVDA", "price": 150}]}
// 응답
{
  "result": {
    "valuation_date": "2026-11-20",
    "fx_rates": [{"currency": "KRW", "rate": 1.0, ...}, {"currency": "JPY", "rate": 8.6039, ...}, {"currency": "USD", "rate": 1380.0, ...}],
    "prices": [
      {"id": 33, "name": "VOO", "price": 610.0, "market_value": 1220.0, "status": "updated", "message": null},
      {"id": 1, "name": "NVIDIA", "price": 150.0, "market_value": null, "status": "skipped",
       "message": "수량(quantity)이 없어 가격으로 재평가할 수 없습니다. upsert_holdings로 quantity를 설정하거나 market_value를 직접 수정하세요"}
    ]
  },
  "total_value_krw": 77111080.0
}
```

### upsert_asset_classes

Level 1 자산군의 목표를 설정하거나 새 자산군을 추가합니다.

| 필드 | 타입 | 설명 |
|---|---|---|
| `code` | string | **필수**. 영문 소문자·숫자·`_` (기존: `equity`, `cash`, `gold`, `bond`) |
| `name` | string | 표시 이름. 새 자산군이면 필수 |
| `target_weight` | number | 가족 전체 대비 목표 (0~100) |
| `tolerance_pp` | number \| null | 허용 범위(%p). `null`이면 `settings.rebalance_band_pp` 사용 |
| `sort_order` | integer | 표시 순서 (새 자산군 기본값: 맨 뒤) |

목표 합계가 100%가 아니어도 저장하고 `warnings`로 알립니다. 여러 번에 나눠 고칠 수 있게 하기 위해서이며,
한 번에 바꾸려면 모든 자산군을 한 호출에 보내면 됩니다. 응답: `asset_classes[]`(전체), `warnings[]`.

```json
{"asset_classes": [{"code": "equity", "target_weight": 75}, {"code": "bond", "target_weight": 15}]}
```

`equity`는 주 섹터를 가지는 유일한 자산군이므로 코드를 바꾸거나 지울 수 없습니다.

### upsert_sectors

Level 2 주 섹터의 목표(주식 위험자산 내부 %)·점검 상한·설명을 설정하거나 새 섹터를 만듭니다.
`name`으로 기존 섹터를 찾고(대소문자 무시), 없으면 새로 만듭니다.

| 필드 | 타입 | 설명 |
|---|---|---|
| `name` | string | **필수**. 찾을 섹터 이름 (없으면 이 이름으로 생성) |
| `new_name` | string | 이름 변경 (다른 섹터와 겹치면 오류) |
| `description` | string | 설명 (분류 기준 등) |
| `target_weight` | number | 위험자산 내 목표 (0~100, 새 섹터 기본 0) |
| `max_weight` | number \| null | 위험자산 내 점검 상한. 넘으면 `over_max` + `critical` 경고 |
| `tolerance_pp` | number \| null | 허용 범위(%p). `null`이면 기본값 |
| `sort_order` | integer | 표시 순서 (새 섹터 기본값: 맨 뒤) |

목표 합계가 100%가 아니면 `warnings`로 알립니다. 응답: `sectors[]`(전체), `warnings[]`.

```json
// 자동차·모빌리티 섹터를 3%로 만들고 Etc를 1%, Telecom을 1%로 줄이기 (합계 100% 유지)
{"sectors": [
  {"name": "Mobility", "target_weight": 3, "description": "자동차·모빌리티"},
  {"name": "Etc / Other Strategies", "target_weight": 1},
  {"name": "Telecom / Connectivity", "target_weight": 1}
]}
```

섹터 이름을 바꿔도 종목은 id로 연결되어 있어 그대로 따라갑니다. 단, 과거 변경 이력에는 당시 이름이 남습니다.

### upsert_sector_groups

여러 주 섹터의 합산 비중을 점검하는 그룹을 만들거나 수정합니다(예: AI 합산 상한 51%, 에너지·전력·원자력 목표 12%/상한 15%).

| 필드 | 타입 | 설명 |
|---|---|---|
| `name` | string | **필수**. 찾을 그룹 이름 (없으면 생성) |
| `new_name` | string | 이름 변경 (다른 그룹과 겹치면 오류) |
| `description` | string | 설명 |
| `sectors` | string[] | 구성 섹터 이름. **보내면 전체 교체**. 새 그룹이면 필수 |
| `target_weight` | number \| null | 위험자산 내 합산 목표 |
| `max_weight` | number \| null | 위험자산 내 합산 점검 상한. 넘으면 `critical` 경고 |

그룹의 허용 범위는 `settings.rebalance_band_pp`를 씁니다. 목표만 있고 상한이 없으면 상태(`over`/`under`)는 계산하지만 경고는 만들지 않습니다.
응답: `sector_groups[]`(전체).

### delete_strategy_items

자산군·주 섹터·섹터 그룹을 삭제합니다. 세 목록 모두 선택이지만 최소 하나는 있어야 합니다.

| 필드 | 타입 | 제약 |
|---|---|---|
| `sector_groups` | string[] | 그룹 이름 |
| `sectors` | string[] | **종목이 배정된 섹터는 삭제 불가** (먼저 [upsert_holdings](#upsert_holdings)로 옮겨야 함). 그룹 구성에서도 빠짐 |
| `asset_classes` | string[] | 종목이 있는 자산군과 `equity`는 삭제 불가 |

그룹 → 섹터 → 자산군 순서로 처리하고, 하나라도 실패하면 전체가 취소됩니다.
응답: `deleted[]`(`"섹터: Mobility"` 형식), `warnings[]`(삭제 후 목표 합계 경고).

### update_settings

보낸 필드만 바꿉니다.

| 필드 | 타입 | 설명 |
|---|---|---|
| `title` | string | 포트폴리오 제목 |
| `valuation_date` | string \| null | 평가 기준일 `YYYY-MM-DD` |
| `strategy_revised_at` | string \| null | 자산배분 전략 개정일 `YYYY-MM-DD` |
| `single_holding_max_weight` | number | 단일 종목 가족 전체 비중 상한(%, 기본 30) |
| `holding_buy_stop_pp` | number | 종목 목표 대비 이만큼 넘으면 신규 매수 중단 검토(%p, 기본 3) |
| `holding_rebalance_pp` | number | 종목 목표 대비 이만큼 넘으면 리밸런싱 검토(%p, 기본 5) |
| `rebalance_band_pp` | number | 자산군·섹터·그룹 기본 허용 범위(%p, 기본 5) |
| `notes` | string | 전략 원칙·점검 규칙 (markdown, **전체 교체**) |

응답: `settings`. `notes`는 대시보드의 '전략 원칙 · 점검 규칙' 카드에 그대로 보입니다.
일부만 고치려면 [get_strategy](#get_strategy)로 현재 내용을 읽은 뒤 수정본 전체를 보내세요.

### import_holdings_xlsx

증권사에서 내보낸 보유주식 내역 엑셀 파일(`.xlsx`) 경로를 읽어 지정된 계좌(또는 파일 내 인식된 계좌)의 보유종목을 일괄 가져옵니다.
서식을 자동 감지(KB증권, 메리츠증권, 미래에셋증권, 삼성증권, 신한투자증권 및 일반 서식)하며, **동일 계좌번호 내의 기존 보유종목은 모두 덮어쓰고 파일에 없는 종목은 삭제**합니다.

| 필드 | 타입 | 설명 |
|---|---|---|
| `file_path` | string | **필수**. 가져올 `.xlsx` 파일 경로 (서버 로컬 경로) |
| `account_number` | string \| null | 계좌번호 (파일 내에 계좌번호가 없거나 강제 지정할 때) |
| `company` | string \| null | 증권사명 (파일 내 증권사명이 없거나 강제 지정할 때) |

규칙:
- **계좌 동기화**: 계좌번호가 일치하는 계좌의 기존 종목 중 파일에 있는 종목은 수량·평가액·단가·손익·수익률 등을 갱신하고, 파일에 없는 종목은 전량 매도로 간주하여 DB에서 삭제합니다.
- **메타데이터 보존 및 추론**: 기존에 등록된 종목의 `target_weight`, `note`, `exposures` 등 사용자가 수동 설정한 정보는 유지되며, 신규 종목은 기존 DB 동일 종목 및 도메인 규칙을 바탕으로 티커·섹터·자산군·전략 태그가 자동 추론됩니다.
- **환율 및 통화 자동 처리**: 해외주식(USD, JPY 등)의 통화 및 환산, 소수점 수량, 예수금/CMA/금현물 계좌를 자동 분류합니다.

응답: `summaries[]` — 각 계좌별 `company`, `account_number`, `total`, `inserted`, `updated`, `deleted` 통계.

## 7. 자주 쓰는 작업 흐름

자연어로 요청하면 클라이언트가 아래 도구를 호출합니다.

| 요청 예 | 도구 호출 |
|---|---|
| "11월 20일 종가로 재평가해줘. USD/KRW 1,380, NVDA 152달러" | `update_market_data` → `get_portfolio_summary` |
| "Broad Market에 VOO 3주를 600달러로 추가했어" | `upsert_holdings` (새 종목) |
| "미래에셋 ISA 계좌(123-45-678901) 등록해줘" | `upsert_accounts` |
| "ISA 계좌에 VOO 3주 샀어" | `list_accounts` → `upsert_holdings` (새 종목, `account_id`) |
| "연금저축 계좌에 뭐 있어?" | `list_holdings` (`account_type: "연금저축"`) |
| "NVDA 10주 더 샀어" | `list_holdings`(query) → `upsert_holdings`(id, quantity 증가) |
| "현대차 전량 매도했어" | `list_holdings` → `delete_holdings` |
| "자동차·모빌리티 섹터를 3%로 만들고 Etc를 1%로 줄여줘" | `upsert_sectors` → (현대차 이동 시) `upsert_holdings` + `sector_change_reason` |
| "지금 신규 자금은 어느 섹터부터 검토해야 해?" | `get_strategy`(원칙 확인) + `get_portfolio_summary`(gap_value, alerts) |

**정기 재평가 (월말 등)**

1. `update_market_data`로 `valuation_date`, `fx_rates`, `prices`를 한 번에 보냅니다.
2. 응답의 `skipped` 종목(수량 없음)은 `upsert_holdings`로 `market_value`를 직접 갱신하거나 수량을 등록합니다.
3. `get_portfolio_summary`로 상태와 경고를 확인합니다.

**seed 데이터 정리**

예제 데이터는 수량, 소유자, 계좌 구분이 없습니다([README](../README.md#예제-데이터seed에-관한-주의)).

- 수량 등록: `{"holdings": [{"id": 1, "quantity": 150, "price": 136.5}]}` — 이후부터 가격만으로 재평가됩니다.
- 소유자 분리: 기존 종목은 본인 몫으로 고치고(`id`, `owner: "본인"`, 수량·가격) 배우자 몫은 새 종목으로 추가합니다.
  같은 `symbol`을 쓰면 `update_market_data`가 두 종목 가격을 함께 갱신합니다.
- 합쳐 둔 종목(`Clearway Energy + FirstEnergy` 등) 분리: 하나는 이름·평가액을 고치고 하나는 새로 추가합니다.
- 계좌 분리: `upsert_accounts`로 계좌를 등록한 뒤, 기존 종목은 한 계좌 몫으로 고치고(`id`, `account_id`, 수량·가격)
  나머지 계좌 몫은 같은 `symbol`로 새로 추가합니다. 종목 한도 경고와 상위 종목은 자동으로 합산됩니다.

## 8. 구현 메모

| 파일 | 역할 |
|---|---|
| [server/src/mcp.rs](../server/src/mcp.rs) | JSON-RPC 처리, `tools/list` 정의(`tool_definitions`), 도구 실행, stdio 전송 |
| [server/src/web.rs](../server/src/web.rs) | `/mcp` 라우트, Origin·토큰 검사(`McpAccess`) |
| [server/src/ops.rs](../server/src/ops.rs) | 쓰기 작업과 입력 검증 (트랜잭션 단위) |
| [server/src/summary.rs](../server/src/summary.rs) | 비중·상태·경고 계산 (GraphQL과 공유) |

- MCP SDK 없이 직접 구현했습니다. 도구만 쓰는 stateless 서버라 프로토콜 범위가 작고, Rocket 라우트에 바로 붙일 수 있기 때문입니다.
- **도구를 추가하려면**: `ops.rs`에 작업 함수 → `mcp.rs`의 `run_tool`에 분기와 실행 함수 → `tool_definitions`에 이름·설명·`inputSchema`·annotations
  → 이 문서의 [6장](#6-도구-레퍼런스) 순서로 고칩니다. 입력 스키마는 직접 작성하므로 `ops.rs`의 입력 구조체와 필드가 일치하는지 확인하세요.
- 입력 구조체의 nullable 필드는 `Option<Option<T>>` + `nullable` 역직렬화기로 '생략'과 `null`을 구분합니다.
- 응답 JSON은 `summary.rs`/`model.rs` 구조체의 serde 직렬화 결과이므로, 필드를 추가하면 MCP와 GraphQL 응답에 함께 나타납니다.
