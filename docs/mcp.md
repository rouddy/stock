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

- 도구와 [투자 전략 설정](#start_onboarding), [섹터별 ETF 탐색](#find_sector_etfs) 프롬프트를 제공합니다. resources와 sampling은 지원하지 않습니다.
- **실제 매매·주문 기능은 없습니다.** 포트폴리오 현황 조회와 종목(모니터링·분류·목표)·자산배분 전략 관리, 증권사 엑셀 잔고 동기화를 제공합니다.
- 기본 읽기 도구는 12개이고 가족 조회 허용 시 14개입니다. stdio는 쓰기 도구 9개를 제공합니다. HTTP에서는 로컬 엑셀 파일 임포트를 제외한 8개 쓰기 도구를 제공합니다. 쓰기 도구는 호출 하나가 하나의 DB 트랜잭션이라, 중간에 실패하면 그 호출의 변경이 모두 취소됩니다.
- **사실(원장) 데이터와 전략 데이터의 분리**: 계좌 등록·삭제, 시세·환율·평가 기준일 직접 갱신, 보유 잔고 수량/평가액 직접 수정·삭제는 MCP에서 제공하지 않으며 REST API(`/api/accounts`, `/api/market-data`, `/api/holdings`)로 처리합니다.
- 세션을 쓰지 않습니다(stateless). 요청마다 독립적으로 처리합니다.

| 전송 방식 | 주소 / 실행 | 언제 쓰나 |
|---|---|---|
| Streamable HTTP | `POST http://127.0.0.1:8000/mcp` | 웹 서버(`stock-portfolio serve`)를 띄워 둔 상태에서 연결할 때 |
| stdio | `stock-portfolio mcp --db <절대경로>` | 서버 없이 클라이언트가 프로세스를 직접 실행할 때 (Claude Desktop 등) |

지원 프로토콜 버전은 `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`입니다.
클라이언트가 `initialize`에서 이 중 하나를 요청하면 그 버전으로 응답하고, 그 밖의 버전을 요청하면 `2025-11-25`로 응답합니다.

## 2. 연결하기

### 투자 전략 처음 설정하기

연결한 앱을 선택하고 **“처음인데 뭐부터 해야 해?”** 또는 **“투자 전략 설정을 이어서 도와줘”**라고 말하세요. 서버는 `initialize`의 `instructions`로 진행 순서를 안내합니다. AI는 먼저 [`get_onboarding_status`](#get_onboarding_status)로 시작할 단계를 확인합니다. 실제 대화와 보고서 작성은 클라이언트의 AI가 담당합니다. 연결만으로 대화가 열리지는 않습니다. 기존에 연결한 앱이라면 도구와 서버 지침을 새로고침하세요.

1. **투자 철학** — `get_strategy`로 저장한 내용을 확인합니다. 투자 목적, 기간, 감수할 손실, 피할 투자를 한 번에 하나씩 묻습니다. 기존 점검 규칙을 포함한 초안을 확인받고 [`update_settings`](#update_settings)로 저장합니다.
2. **섹터 선정** — 관심 산업과 투자 원칙을 바탕으로 섹터 이름, 포함할 사업과 제외할 사업을 정합니다. 정해 둔 기준은 다시 묻지 않습니다.
3. **벤치마크 ETF** — [`list_etf_benchmarks`](#list_etf_benchmarks)로 후보를 찾고 섹터별 근거, 차이, 출처와 기준일을 한 표에 모읍니다. 기존 섹터는 [`compare_sector_etf`](#compare_sector_etf)로 비교할 수 있습니다. 새 섹터는 사용자 승인 후 ETF와 함께 [`upsert_sectors`](#upsert_sectors) 한 번으로 저장한 다음 비교합니다. **설정 → 자산배분 → 벤치마크 ETF**에서 나중에 수정할 수 있습니다. 벤치마크 등록은 매매, 관심 종목 등록, 목표 비중 변경과 별개입니다.
4. **투자 방향 보고서** — `get_portfolio_summary`와 투자 원칙을 토대로 현재 배분, 집중 위험, 앞으로 검토할 순서와 근거를 정리합니다. 잔고나 목표가 부족하면 부족액을 추정하지 않고 필요한 정보와 점검 계획을 제시합니다.

설정을 보류하고 보고서만 요청할 수도 있습니다. 대화 중인 초안과 보고서는 서버에 저장하지 않습니다. 다른 클라이언트에서 같은 원장에 연결하면 승인해 저장한 내용부터 이어갈 수 있습니다.

### 2.1 Claude Code

```bash
# HTTP — 설정 → MCP 토큰에서 발급한 계정 토큰을 전달
claude mcp add --transport http portfolio http://127.0.0.1:8000/mcp \
  --header "Authorization: Bearer <token>"

# stdio — 서버 없이 DB 파일을 직접 사용 (경로는 반드시 절대 경로)
cd server && cargo build --release
claude mcp add portfolio -- /절대경로/stock/server/target/release/stock-portfolio \
  mcp --db /절대경로/stock/server/data/portfolio.db
```

등록 후 Claude Code에서 `/mcp`로 연결 상태와 도구 목록을 확인할 수 있습니다.

### ChatGPT 커스텀 MCP 앱

[Stock 플러그인](../GPTPlugin/README.md)을 설치한 경우 시작 안내 또는 대화 예시를 선택하면 됩니다. 서버 URL을 직접 등록하는 경우에도 **“투자 전략 설정을 도와줘”**라고 요청할 수 있습니다. 플러그인의 시작 스킬과 대화 예시는 플러그인 패키지에 포함됩니다.

ChatGPT에서 커스텀 MCP 서버를 추가할 때 서버 URL을 `https://stock.ster.pe.kr/mcp`로 지정하고 인증 방식으로 **OAuth**를 선택합니다. 클라이언트 등록 방식이 표시되면 **동적 클라이언트 등록(DCR)**을 선택하세요. 클라이언트 ID와 시크릿은 비워 둡니다. 연결 과정에서 stock의 Google 계정으로 로그인하고, 연결 승인 화면에 표시된 계정을 확인한 다음 도구를 검색합니다.

운영에서는 `ROCKET_PUBLIC_URL`을 사용자가 접속하는 HTTPS 주소로 설정합니다. 기존 Google 로그인 콜백은 `<public_url>/api/auth/google/callback`입니다. [ChatGPT 커스텀 MCP 설정 안내](https://developers.openai.com/api/docs/guides/custom-mcp-server)

### Gemini CLI

프로젝트에서 처음 한 번 등록합니다.

```bash
gemini mcp add --transport http stock https://stock.ster.pe.kr/mcp
```

Gemini CLI에서 `/mcp list`로 연결을 확인하고 인증이 필요하면 `/mcp auth stock`을 실행하세요. 직접 운영하는 서버에서는 Gemini CLI의 로컬 콜백 주소가 [허용되는지 확인](#32-인증과-origin-검사)하세요.

[`start_onboarding`](#start_onboarding)이 검색되면 `/start_onboarding`을 실행하세요. 자연어로 **“stock에 저장된 설정을 확인하고 다음에 뭘 해야 할지 알려 줘”**라고 요청해도 됩니다. [Gemini CLI의 MCP 서버와 프롬프트 사용법](https://geminicli.com/docs/tools/mcp-server/)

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
curl -s -H "Authorization: Bearer <token>" -X POST http://127.0.0.1:8000/mcp -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"1"}}}'

# 도구 목록
curl -s -H "Authorization: Bearer <token>" -X POST http://127.0.0.1:8000/mcp -d '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'

# 도구 호출
curl -s -H "Authorization: Bearer <token>" -X POST http://127.0.0.1:8000/mcp \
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
| `mcp_allowed_origins = ["https://..."]` | `ROCKET_MCP_ALLOWED_ORIGINS='["https://..."]'` | localhost 외에 허용할 브라우저 Origin (정확히 일치) |
| `mcp_oauth_redirect_uris = ["https://.../callback"]` | `ROCKET_MCP_OAUTH_REDIRECT_URIS='["https://.../callback"]'` | 추가 MCP OAuth 클라이언트의 콜백 주소 (정확히 일치). ChatGPT 콜백은 기본 허용 |
| `mcp_oauth_allow_dynamic_redirects = true` | `ROCKET_MCP_OAUTH_ALLOW_DYNAMIC_REDIRECTS=true` | DCR에서 에이전트가 보낸 HTTPS 및 루프백 HTTP 콜백을 받아들임. 기본값은 `false`, stock Kubernetes 설정은 `true` |

- **Origin 검사**(DNS rebinding 방지): `Origin` 헤더가 있는 요청은 호스트가 `localhost`, `127.0.0.1`, `[::1]`(포트 무관)이거나
  `mcp_allowed_origins`에 있을 때만 받고, 아니면 `403`을 응답합니다. CLI 클라이언트처럼 `Origin`을 보내지 않으면 검사하지 않습니다.
- **OAuth 2.1**은 Google 로그인과 계정별 연결 승인을 거쳐 토큰을 발급합니다. 서버는 `/.well-known/oauth-protected-resource/mcp`와 `/.well-known/oauth-authorization-server`에서 탐색 정보를 제공하고, 인가 코드 교환 시 PKCE S256과 `/mcp` 리소스 일치를 확인합니다. 액세스 토큰은 최대 1시간, 갱신 토큰은 최초 발급부터 최대 30일 유효합니다. OAuth 클라이언트에서 `/oauth/revoke`로 연결 토큰을 폐기할 수 있습니다.
- **동적 콜백**을 허용하면 에이전트별 주소를 배포 설정에 추가하는 절차 없이 DCR을 사용할 수 있습니다. 서버는 인가 요청의 콜백을 해당 클라이언트가 등록한 전체 URI와 정확히 비교합니다. 연결 승인 화면에서 에이전트의 콜백 주소와 접근할 stock 계정을 확인하세요.
- **직접 발급 토큰**은 Google 로그인 후 **설정 → MCP 토큰**에서 발급하고 `Authorization: Bearer <token>`으로 전달합니다. 토큰은 발급 시 한 번 표시되고, 서버에는 해시만 저장합니다. 계정마다 활성 수동 토큰은 하나이며 재발급이나 폐기 후 기존 토큰으로 요청하면 `401`을 반환합니다.
- HTTP MCP는 토큰 소유자의 원장과 KB 연결을 사용합니다. 웹 드롭다운은 MCP에 영향을 주지 않습니다. 모든 쓰기 도구와 `list_holdings`, `get_portfolio_summary`, `get_strategy`는 항상 개인 범위입니다. 기존 공용 토큰을 쓰던 클라이언트는 계정별 토큰으로 교체합니다. 외부망에서 연결할 때는 HTTPS를 사용하세요.
- **가족 조회는 연결별 선택 사항입니다.** 수동 토큰은 설정에서 가족 조회를 선택해 발급하거나 재발급합니다. OAuth는 연결 승인 화면에서 선택하며 갱신 시 선택을 유지합니다. 기존 연결의 기본값은 개인 전용입니다. 개인 전용 연결에는 가족 도구가 표시되지 않고 직접 호출해도 `isError: true`를 반환합니다.
- 관리자가 구성원을 해제하거나 구성원이 탈퇴하면 해당 사용자의 기존 수동 토큰과 OAuth 연결은 개인 전용으로 바뀝니다. 마지막 구성원이 나가면 관리자의 기존 연결도 개인 전용이 됩니다. 각 조회는 요청 시점의 가족 구성원만 포함합니다.

#### 재로그인이 필요할 때 확인할 로그

서버는 OAuth 등록·승인·토큰 발급·갱신·폐기와 `/mcp` 인증 거절을 표준 오류에 `[mcp-auth]` JSON 한 줄로 기록합니다. Kubernetes에서 지난 하루의 기록을 보려면 다음 명령을 실행합니다.

```sh
kubectl -n stock logs deployment/stock -c server --since=24h | rg -F '[mcp-auth]'
```

`client_ref`는 같은 OAuth 클라이언트 등록을, `grant_ref`는 최초 승인과 그 뒤의 갱신을 연결하는 해시 식별값입니다. `callback_kind`는 콜백 호스트의 분류입니다. 갱신 시에는 토큰에 연결된 클라이언트의 등록 정보를 사용하며 여러 종류의 콜백을 등록했으면 `mixed`로 표시합니다. `user_agent_kind`는 요청의 User-Agent에서 추정한 분류입니다. 로그에는 토큰, 인가 코드, 쿠키, 이메일, 원본 콜백 URL을 넣지 않습니다.

- `/mcp`의 `missing_authorization`은 첫 인증 탐색에서도 발생합니다. `access_token_expired`가 보이면 같은 `grant_ref`의 `/oauth/token` 기록을 확인합니다. `rotated`는 갱신 성공이며, `access_expires_at`과 `refresh_expires_at`은 Unix 초 단위의 만료 시각입니다.
- 같은 서버에서 같은 클라이언트의 갱신 요청이 동일한 토큰으로 겹치면 한 요청만 새 토큰을 받습니다. 대기했던 요청은 HTTP `400`과 `refresh_conflict`를 받습니다. 클라이언트는 성공한 요청에서 받은 토큰을 사용합니다. 갱신이 끝난 뒤 이전 토큰을 다시 보내면 `invalid_grant`가 반환되고 연결이 폐기됩니다.
- `issued_without_refresh`는 갱신 토큰 없이 발급된 연결입니다. 갱신 실패의 `reason`은 토큰 만료(`refresh_token_expired`), 클라이언트 불일치(`refresh_client_mismatch`), 이전 토큰 재사용에 따른 연결 폐기(`refresh_reused_grant_revoked`) 등을 구분합니다. 이미 삭제된 토큰은 `refresh_token_unknown`으로 기록될 수 있습니다.

### 3.3 stdio

- 표준 입력에서 **한 줄에 JSON-RPC 메시지 하나**를 읽고, 응답도 한 줄에 하나씩 표준 출력에 씁니다. 빈 줄은 무시합니다.
- 로그는 모두 표준 에러로 나갑니다(stdout에는 MCP 메시지만 나감).
- 표준 입력이 닫히면(EOF) 프로세스가 끝납니다.
- `Rocket.toml`을 현재 디렉터리와 상위 디렉터리에서 찾고, `database_path`는 실행 위치 기준 상대 경로입니다. 클라이언트가 띄우는 프로세스는 작업 디렉터리가 정해져 있지 않으므로 **`--db`에 절대 경로를 주세요.**
- 모든 원장은 같은 DB를 씁니다. stdio는 기본 원장을 사용하며, `mcp --db <경로 또는 URL> --user <이메일>`로 해당 Google 계정의 원장을 선택할 수 있습니다.
- stdio에서 가족 조회도 필요하면 `server/`에서 `cargo run -- mcp --user me@example.com --family-read`로 시작합니다. `--family-read`는 `mcp`와 `--user`를 함께 지정할 때만 허용됩니다.
- 웹 서버와 stdio 프로세스가 같은 SQLite 파일을 동시에 열어도 됩니다. SQLite WAL 모드와 busy_timeout(5초)으로 동시 접근을 처리합니다. 대시보드는 30초마다 다시 읽으므로 stdio로 바꾼 내용도 곧 화면에 반영됩니다.

## 4. JSON-RPC 처리 규칙

| method | 처리 |
|---|---|
| `initialize` | 프로토콜 버전 협상, `tools`와 `prompts` 기능(각각 `listChanged: false`), `serverInfo`, `instructions`(사용 안내문) 응답 |
| `ping` | `{}` |
| `tools/list` | 개인 전용은 stdio 21개·HTTP 20개, 가족 조회 허용 시 stdio 23개·HTTP 22개 도구의 이름·제목·설명·입력 스키마(JSON Schema)·annotations |
| `tools/call` | 도구 실행 ([6장](#6-도구-레퍼런스)) |
| `prompts/list` | [`start_onboarding`](#start_onboarding), [`find_sector_etfs`](#find_sector_etfs)의 이름·제목·설명·인자 |
| `prompts/get` | 투자 전략 설정 안내 또는 등록된 섹터에 맞는 ETF 조사 `messages` 반환 |
| `resources/list`, `resources/templates/list` | 빈 목록 (광고하지 않지만 일부 클라이언트가 호출하므로) |
| `notifications/*` 등 id 없는 메시지 | 처리 없이 무시 |
| 그 밖의 method | `-32601 Method not found` |

**JSON-RPC 오류 코드**

| 코드 | 상황 |
|---|---|
| `-32700` | JSON 파싱 실패 (`id: null`) |
| `-32600` | 객체가 아니거나 `method`가 없는 메시지, 빈 배치 |
| `-32601` | 지원하지 않는 method |
| `-32602` | `tools/call`에 `params.name`이 없거나 알 수 없는 도구 이름, 잘못된 프롬프트 이름·인자 또는 미등록 섹터 |
| `-32603` | 프롬프트 생성 중 원장 조회 실패 |

**도구 실행 오류는 JSON-RPC 오류가 아닙니다.** 인자 검증 실패, 존재하지 않는 id·섹터, 제약 위반 등은
`result.isError: true`와 `"오류: ..."` 텍스트로 돌려줍니다. 모델이 메시지를 읽고 인자를 고쳐 다시 호출할 수 있게 하기 위해서입니다.
배열 인자 처리 중 실패하면 메시지 앞에 위치가 붙습니다.

```json
{
  "jsonrpc": "2.0", "id": 5,
  "result": {
    "content": [{ "type": "text", "text": "오류: stocks[0] (id=10) 처리 실패: 기존 종목의 섹터 비중을 바꾸려면 sector_change_reason(변경 사유)이 필요합니다" }],
    "isError": true
  }
}
```

도구의 정상 결과는 `content[0].text`에 **압축된 JSON 문자열** 하나로 들어갑니다(`structuredContent`는 쓰지 않음).

```json
{ "jsonrpc": "2.0", "id": 3, "result": { "content": [{ "type": "text", "text": "{\"count\":1,\"holdings\":[...]}" }], "isError": false } }
```

### start_onboarding

[투자 전략 처음 설정하기](#투자-전략-처음-설정하기)에 사용하는 표준 MCP 프롬프트입니다. 목록에서 **투자 전략 처음 설정하기 · 이어하기**를 선택하세요. 프롬프트를 명령으로 보여 주는 클라이언트에서는 `/start_onboarding`으로 실행할 수 있습니다. 프롬프트를 지원하지 않는 클라이언트에서는 앱을 지정하고 자연어로 요청하세요.

```json
{"jsonrpc":"2.0","id":8,"method":"prompts/list"}
```

```json
{"jsonrpc":"2.0","id":9,"method":"prompts/get","params":{"name":"start_onboarding"}}
```

`arguments`는 생략하거나 `{}`로 보냅니다. 프롬프트를 가져오면 사용자 역할의 [안내문](../server/src/mcp/onboarding.md)만 반환합니다. 이때 원장 조회, 외부 검색, 변경은 없습니다. 클라이언트가 안내문을 모델에 전달하면 모델이 `get_onboarding_status`와 `get_strategy`로 최신 상태를 조회해 대화를 시작합니다. 프롬프트 실행 자체가 저장 동의로 간주되지 않습니다.

### find_sector_etfs

[표준 MCP 프롬프트](https://modelcontextprotocol.io/specification/2025-11-25/server/prompts)입니다. 예를 들어 `AI Infrastructure` 섹터에 맞는 ETF를 찾으려면 먼저 `get_strategy`에서 등록된 섹터 이름을 확인합니다. HTTP와 stdio 모두 다음 두 요청을 지원합니다.

```json
{"jsonrpc":"2.0","id":10,"method":"prompts/list"}
```

```json
{"jsonrpc":"2.0","id":11,"method":"prompts/get","params":{"name":"find_sector_etfs","arguments":{"sector":"AI Infrastructure"}}}
```

필수 문자열 `sector`에는 이름만 전달합니다. 서버는 인증된 원장에서 그 섹터의 최신 설명과 기존 `benchmark_etfs`를 읽어 `result.messages[0]`에 사용자 역할의 텍스트를 반환합니다. 프롬프트를 가져올 때 외부 검색이나 원장 변경은 일어나지 않습니다.

클라이언트가 이 메시지를 모델에 전달하면 투자 대상과 가치사슬, 편입·제외 기준을 분석하고 한글·영문 키워드로 `list_etf_benchmarks`를 검색하도록 안내합니다. 이어서 운용사·지수 방법론과 `compare_sector_etf` 결과를 살펴보고 후보별 일치점·차이·집중 위험·근거와 기준일을 제시합니다. 설명이 부족하거나 보유내역이 일부만 공개된 경우에는 그 한계를 표시합니다. 등록은 별도로 사용자가 선택한 후 설정 화면이나 `upsert_sectors`로 처리합니다.

## 5. 응답 값 규칙

| 항목 | 규칙 |
|---|---|
| 키 이름 | snake_case (GraphQL은 같은 값을 camelCase로 돌려줌) |
| 원화 금액 | `value_krw`, `current_value`, `target_value`, `gap_value`, `total_value` 등 — **원 단위 반올림** |
| 보유 통화 금액 | `market_value`, `price` — 반올림하지 않은 원래 값 (USD, JPY 등) |
| 비중 | % 단위. 일반 현황은 소수 둘째 자리로 반올림하며 `sectors[].positions[].weight`와 ETF 비교값은 계산 정밀도를 유지 |
| 차이 | 일반 현황의 `diff_pp` = 현재 − 목표 (%p), `gap_value` = 목표 금액 − 현재 금액 (**양수면 부족, 음수면 초과**) |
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
| [`query_kb`](#query_kb) | 읽기 | readOnly, openWorld | KB증권의 시세·기업개요·잔고·환율 조회 |
| [`list_etf_benchmarks`](#list_etf_benchmarks) | 읽기 | readOnly, openWorld | 국내·미국 상장 ETF 검색 |
| [`compare_sector_etf`](#compare_sector_etf) | 읽기 | readOnly, openWorld | 운용사 보유내역과 섹터 내 현재·목표 비중 비교 |
| [`preview_sector_allocation`](#preview_sector_allocation) | 읽기 | readOnly | 섹터 내부 % 변경안과 전체 자산 기준 환산값 |
| [`apply_sector_allocation`](#apply_sector_allocation) | 쓰기 | | 승인한 변경안을 재검증 후 일괄 저장 |
| [`list_my_positions`](#list_my_positions) | 읽기 | readOnly | 본인의 종목별 합산 보유 수량 |
| [`list_family_positions`](#list_family_positions) | 읽기 | readOnly | 가족 조회 허용 시 본인을 포함한 가족 합산 수량 |
| [`get_family_portfolio_summary`](#get_family_portfolio_summary) | 읽기 | readOnly | 가족 조회 허용 시 본인 전략으로 계산한 가족 현황 |
| [`get_portfolio_summary`](#get_portfolio_summary) | 읽기 | readOnly | 개인 포트폴리오 현황 |
| [`list_stocks`](#list_stocks) | 읽기 | readOnly | 모니터링·목표 종목 목록 (보유 + 미보유, 합산 비중·부족액) |
| [`list_holdings`](#list_holdings) | 읽기 | readOnly | 계좌별 보유 잔고 목록 + 필터 |
| [`get_onboarding_status`](#get_onboarding_status) | 읽기 | readOnly | 개인 전략 설정 진행 상황과 다음 단계 |
| [`get_strategy`](#get_strategy) | 읽기 | readOnly | 목표 설정, 환율, 규칙, 전략 메모 |
| [`get_sector_change_history`](#get_sector_change_history) | 읽기 | readOnly | 섹터 변경 이력 |
| [`list_accounts`](#list_accounts) | 읽기 | readOnly | 증권 계좌 목록 + 계좌별 평가액 |
| [`upsert_stocks`](#upsert_stocks) | 쓰기 | idempotent | 모니터링·목표 종목 추가 및 분류·목표·메모 수정 |
| [`delete_stocks`](#delete_stocks) | 쓰기 | destructive, idempotent | 모니터링 종목 삭제 (**보유 주식 0일 때만 성공**) |
| [`import_holdings_xlsx`](#import_holdings_xlsx) | 쓰기 | destructive, idempotent | stdio에서 증권사 잔고 파일(XLSX, XLS, CSV)로 등록 계좌 잔고 자동 동기화 (`dry_run` 지원) |
| [`upsert_asset_classes`](#upsert_asset_classes) | 쓰기 | idempotent | 자산군 목표 |
| [`upsert_sectors`](#upsert_sectors) | 쓰기 | idempotent | 섹터 목표·설명·벤치마크 |
| [`upsert_sector_groups`](#upsert_sector_groups) | 쓰기 | idempotent | 섹터 합산 점검 그룹 |
| [`delete_strategy_items`](#delete_strategy_items) | 쓰기 | destructive, idempotent | 자산군·섹터·그룹 삭제 |
| [`update_settings`](#update_settings) | 쓰기 | idempotent | 제목, 전략 개정일, 한도 규칙, 메모 (`valuation_date` 제외) |

`query_kb`, `list_etf_benchmarks`, `compare_sector_etf`는 외부 HTTPS 요청을 사용할 수 있어 `openWorldHint: true`입니다. 세 도구 모두 포트폴리오 데이터를 읽기만 합니다.

> **MCP에서 제공하지 않는 작업 (REST API 전용)**: 계좌 등록·삭제(`/api/accounts`), 시세·환율·평가 기준일 갱신(`/api/market-data`), 보유 잔고 직접 추가·수정·삭제(`/api/holdings`)는 사실(원장) 데이터 보호를 위해 REST API로만 제공합니다. 자세한 경로는 [server/README.md 5.2](../server/README.md#52-라우트)를 보세요.

### query_kb

설정 → **연동 → API 연결 → KB증권**에서 개인 Open API의 App Key와 App Secret을 입력하고 **연결 확인 및 저장**을 누릅니다. 서버는 토큰 발급에 성공한 키 쌍만 저장합니다. 교체에 실패하면 기존 연결로 계속 조회할 수 있습니다. 저장 후 **연결 테스트**는 환율 조회를 실행합니다. **연결 해제**는 이 포트폴리오에서 자격증명을 제거합니다. 증권사 측 키 폐기는 KB 포털에서 진행합니다. [KB 개발 가이드](https://openapi.kbsec.com/guide_b2c)

HTTP MCP에서는 토큰을 발급한 계정의 KB 연결을 사용합니다. 원격 브라우저는 HTTPS 및 허용 Origin을 설정하세요. 서버에서 국내 IP로 KB 운영 서버에 접속할 수 있어야 합니다. stdio는 웹과 같은 DB 경로와 같은 보호 키 파일을 사용합니다. [KB 접속 정책](https://openapi.kbsec.com/intro)

| `kind` | 추가 인자 | KB 조회 |
|---|---|---|
| `candidates` | 없음 | 국내 당일 거래대금 상위 30종목 IVU10210 |
| `company` | `symbol` | 국내 기업개요 IVM10050 |
| `quote` | `symbol`, 선택 `exchange` | 국내 IVU10140, 해외 GSS10030 |
| `fx` | 없음 | 환율종합 IVA60190 |
| `domestic_balance` | 선택 `next_key` | 인증 계좌 국내 보유주식 SSQM1801 |
| `overseas_balance` | 선택 `next_key` | 인증 계좌 해외주식 잔고평가 SPQM2226 |

예를 들어 `{"kind":"quote","symbol":"005930"}`, `{"kind":"quote","symbol":"MSFT","exchange":"NAS"}`를 사용할 수 있습니다. 국내 코드는 `.KS`, `.KQ` 접미사를 허용합니다. 거래소 기본값은 `KRX`이며, 해외 코드는 NAS, NYS, AMX, HKS, SHS, SZS, TSE, HSX, HNX입니다. 응답에는 `source`, `tr`, UTC 조회 시각 `retrieved_at`, KB 업무 응답 `data`가 들어갑니다. 잔고에 다음 키가 있으면 같은 종류로 다음 페이지를 조회합니다. 서버 조회 시각과 원천 시세의 기준 시각은 구분해서 표시하세요. 라이브 조회 결과와 로컬 원장의 평가 기준일은 각각 유지됩니다.

### list_etf_benchmarks

`{"query":"반도체"}` 또는 `{"query":"semiconductor"}`처럼 티커·상품명·투자 목적의 키워드(1~100자)를 전달합니다. 공백으로 나눈 검색어를 모두 포함하는 국내·미국 상품을 최대 30개까지 반환합니다. `benchmarks[]`에는 `symbol`, `name`, `market`, `objective`(제공되는 경우)가 있습니다. `unavailable[]`에는 조회 실패한 시장이 표시됩니다. 상장 명부를 서버에 받아 검색하므로 검색어를 외부로 보내지 않습니다.

인자를 생략하면 기존 기본 상품인 SOXX, ICLN, IVV의 종목코드, 투자 목적, 운용사 CSV 주소를 반환합니다.

### compare_sector_etf

예시 입력은 `{"sector":"AI Infrastructure","etf":"SOXX","limit":10,"offset":0}`입니다. `sector`와 `etf`가 필수이며 아직 설정에 추가하지 않은 ETF도 비교할 수 있습니다. 기본 상품과 지원하는 iShares 미국 공식 상품 페이지 URL은 [운용사 보유내역 CSV](https://www.ishares.com/us/products/239705/ishares-semiconductor-etf/latest-holdings.csv)를 사용합니다. 다른 국내·미국 상장 ETF는 네이버 증권의 공개 상위 10개 구성종목을 사용합니다. `HUMN` 등 미국 Roundhill ETF에서 네이버 조회 코드 보정 후에도 비중이 없으면 [Roundhill 일별 CSV](APIS.md#nasdaq-trader와-운용사-보유내역)에서 상위 10개를 가져옵니다. 이 경우에도 `top_10_only`는 true이며 `benchmark.holdings_url`은 사용한 날짜의 CSV 주소입니다.

- `source`, `benchmark`에 출처와 상품 정보가 있습니다. `as_of`는 ETF 기준일(미제공 시 null), `valuation_date`는 내 포트폴리오 평가일입니다.
- `rows[].holding`은 이 섹터에 속한 종목의 전체 보유액(`full_value_krw`), 섹터 기여율(`allocation_pct`), 배정액(`allocated_value_krw`)과 배정 전 비중(`full_weight`)입니다. 배정 전 비중은 이 섹터에 속한 모든 종목의 전체 보유액 합계가 기준입니다. 식별할 수 없는 ETF 구성종목의 `holding`은 null입니다.
- `rows[]`의 `current_sector_weight`와 `target_sector_weight`에는 섹터 기여율이 반영됩니다. `etf_weight`는 ETF 전체 대비 비중입니다. `current_diff_pp`는 배정 후 비중에서, `full_diff_pp`는 배정 전 비중에서, `diff_pp`는 섹터 내부 목표 비중에서 ETF 비중을 뺀 값입니다. 분모가 0이거나 비중을 알 수 없으면 해당 값과 차이는 null입니다.
- `match_status`는 `matched`(일치), `etf_only`(이 섹터에 없음), `unresolved`(식별 불가), `portfolio_only`(전체 내역에 없음), `outside_top_10`(공개 상위 목록에 없음)입니다. `top_10_only: true`이면 목록 밖의 편입 여부는 확인할 수 없습니다. `tracked_stock_id`가 있는 종목은 원장의 다른 곳에 이미 등록되어 있습니다.
- `missing_weight_count`는 공개 내역 중 비중 미공시 행 수입니다. 주식 외 비중 합계 `non_equity_weight`는 상위 10개만 제공되는 경우 null입니다. `limit`은 기본 50, 최대 200이며 `next_offset`이 null이면 마지막 페이지입니다.

### preview_sector_allocation

`sector`와 `stocks[]`를 입력합니다. 기존 종목은 `id`, 신규 종목은 `name`과 `symbol`을 사용합니다. 각 항목의 `weight_in_sector`는 해당 섹터 **내부**의 목표 %입니다. 변경 대상만 보내며, 생략한 기존 목표도 합계 검증에 포함합니다. 섹터 예산에 여유를 남길 수 있습니다. 변경 후 합계가 예산을 넘으면 줄일 종목도 함께 제안하세요.

```json
{"sector":"전력망","stocks":[{"id":12,"weight_in_sector":60},{"name":"후보 B","symbol":"BBB","weight_in_sector":40}]}
```

예를 들어 주식 목표 80%, 전력망 목표 25%에서 위 변경은 포트폴리오 전체 목표 12%와 8%가 됩니다. 응답의 `changes[]`에는 각 종목의 변경 전후 전체·섹터 내부 목표가 있으며, `unallocated_weight_in_sector`는 남은 섹터 예산입니다. 사용자에게 변경안과 근거를 보여주고 승인을 받습니다.

위 예시는 두 종목 모두 전력망 기여 비중이 100%인 경우입니다. 기존 종목의 기여 비중이 50%라면 전체 목표는 24%입니다. 전체 종목 목표를 구할 때는 섹터 예산에 내부 목표 비율을 곱하고 해당 종목의 섹터 기여율로 나눕니다. 신규 종목은 해당 섹터에 100% 배정됩니다. `changes[].sector_allocations`는 적용되는 종목별 비중이며, `other_sectors[]`에는 나머지 관련 섹터의 이름, 변경 전후 배정 목표 합계와 섹터 예산이 모두 전체 자산 기준 %로 표시됩니다.

### apply_sector_allocation

승인받은 미리보기 입력에 응답의 `preview_id`를 추가해 호출합니다. 서버는 현재 DB를 기준으로 변경안을 다시 계산하고 일치하는 변경만 하나의 트랜잭션으로 반영합니다. 성공 결과에는 `saved_ids[]`와 `warnings[]`가 추가됩니다. 예산·대상·기존 목표가 바뀌어 변경안이 달라지면 다시 미리보기 후 승인을 받습니다. 사용자 확인은 MCP 호스트가 담당하며 `preview_id`는 변경안 일치 검사에 사용합니다. 관심 등록만 승인한 경우에는 목표를 생략한 `upsert_stocks`를 호출합니다.

### list_my_positions

기본 연결에서 내 원장의 보유 수량을 종목당 한 행으로 조회합니다. 계좌별 내역에는 [`list_holdings`](#list_holdings)를 사용합니다. 두 수량 도구 모두 `{}` 또는 `{"symbol":"AAA"}`를 받습니다. 티커는 대소문자를 구분하지 않고 전체 문자열을 비교합니다. 사용자 ID와 가족 ID는 받지 않습니다.

### list_family_positions

가족 조회를 허용한 연결에서 본인과 현재 가족의 수량을 합칩니다. 정규화한 티커가 같으면 합산합니다. 티커 없는 주식은 구성원과 원본 ID별로 구분하고 현금은 이름과 자산군을 함께 비교합니다. 보유하지 않은 관심 종목은 제외합니다. 계좌번호, 개별 소유자와 분류 메모를 반환하지 않습니다.

```json
{
  "scope": "family",
  "member_count": 2,
  "count": 2,
  "positions": [
    {"name":"공통 종목","symbol":"AAA","quantity":3.75,"quantity_complete":true,"known_quantity":3.75,"my_quantity":2.25,"my_quantity_complete":true},
    {"name":"일부 수량 누락","symbol":"BBB","quantity":null,"quantity_complete":false,"known_quantity":3,"my_quantity":3,"my_quantity_complete":true}
  ]
}
```

- `scope`는 `personal` 또는 `family`이고, `member_count`는 본인을 포함한 조회 인원수입니다. `count`는 필터를 적용한 종목 수입니다.
- `quantity`는 전체 합계입니다. 평가액만 있는 보유 행이 섞이면 `quantity_complete=false`와 `quantity=null`을 반환합니다. 이때 `known_quantity`는 확인된 부분의 합계이고 전혀 알 수 없으면 `null`입니다.
- `my_quantity`는 본인 보유량입니다. 본인이 보유하지 않으면 0이며, 본인 수량이 일부라도 누락되면 `null`과 `my_quantity_complete=false`를 반환합니다.

### get_family_portfolio_summary

인자는 `{}`입니다. `scope="family"`, `strategy_basis="personal"`, `member_count`와 함께 합산 평가액, 보유 행 수, 보유 종목 수(`held_stock_count`), 자산군·섹터·그룹, 분류 현황, 상위 종목과 경고를 반환합니다. 각 원장의 환율로 원화 환산 후 요청자의 분류와 목표 비중을 적용합니다. 계좌별 잔고, 소유자별 표, 원칙 본문, 다른 구성원의 전략은 제공하지 않습니다.

### get_portfolio_summary

내 포트폴리오 상태를 계산해 돌려줍니다. 인자는 없습니다.

| 필드 | 설명 |
|---|---|
| `settings` | 설정·한도 규칙·전략 메모 ([update_settings](#update_settings) 참고) |
| `fx_rates[]` | `currency`, `rate`(1 단위당 KRW), `updated_at` |
| `total_value` / `equity_value` | 포트폴리오 전체 / 주식 위험자산 원화 평가액 |
| `holding_count` | 계좌별 보유 행 수 (같은 종목을 여러 계좌에 나눠 보유하면 계좌마다 1개) |
| `stock_count` / `unheld_stock_count` | 전체 모니터링 종목 수 / 미보유 모니터링 종목 수 |
| `asset_classes[]` | 자산군별 현재 vs 목표 (아래) |
| `asset_class_target_sum` / `sector_target_sum` | 목표 비중 합계 (100이 아니면 `config` 경고) |
| `sectors[]` | 섹터별 현재 vs 목표 (아래) |
| `unclassified_equity_value` | 종목별로 섹터에 배정되지 않은 평가액 합계 |
| `sector_coverage` | 주식 평가액 중 섹터에 배정된 비율(%). 주식 평가액이 없으면 `null` |
| `unclassified_value` / `unclassified_stock_count` | 대응 자산군이 없는 금액과 주식 미배정 금액의 합, 해당 보유 종목 수 |
| `sector_groups[]` | 섹터 그룹 합산 점검 (아래) |
| `owners[]` | `owner`, `value`, `weight` — 소유자별 합계 |
| `accounts[]` | 계좌별 합계 — [list_accounts](#list_accounts)의 `accounts[]`와 같음 |
| `unassigned_account_value` | 계좌가 지정되지 않은 종목 금액 |
| `exposures[]` / `strategy_tags[]` | `tag`, `value`, `weight`, `holdings[]` — 태그별 합계 (보유 종목 기준, 합이 100%가 아님) |
| `top_holdings[]` | 상위 10개 보유 종목 `id`(`stocks.id`), `holding_ids[]`, `name`, `sector_allocations[]`, `sector`, `value_krw`, `weight` — 계좌별 보유분 합산 |
| `alerts[]` | `level`, `scope`, `subject`, `message` — 생성 규칙은 [README](../README.md#경고-규칙) |

`asset_classes[]` 항목:

| 필드 | 설명 |
|---|---|
| `code`, `name` | 자산군 코드와 이름 |
| `current_value`, `current_weight` | 현재 금액, 포트폴리오 전체 대비 비중 |
| `target_weight`, `target_value` | 목표 비중, 목표 금액(= 포트폴리오 전체 × 목표 비중) |
| `gap_value`, `diff_pp` | 목표까지 남은 금액, 비중 차이 |
| `tolerance_pp`, `status` | 적용된 허용 범위, 상태 |

`sectors[]` 항목:

| 필드 | 설명 |
|---|---|
| `id`, `name`, `description` | 섹터 정보 |
| `current_value` | 종목별 원화 평가액에 해당 섹터 기여율을 곱한 뒤 합산한 금액 |
| `weight_in_equity` / `weight_in_total` | 위험자산 내 비중 / 포트폴리오 전체 대비 비중 |
| `target_weight` | 위험자산 내 목표(%) |
| `target_weight_in_total` | 포트폴리오 전체 기준 목표(%) = 위험자산 목표 × 섹터 목표 |
| `target_value`, `gap_value`, `diff_pp` | 목표 금액(= 포트폴리오 전체 × 위험자산 목표 × 섹터 목표), 목표까지 금액, 비중 차이 |
| `max_weight`, `tolerance_pp`, `status` | 점검 상한, 허용 범위, 상태 |
| `holdings[]` | 이 섹터에 평가액을 배정하는 보유 종목 이름 (여러 계좌에 있어도 한 번만) |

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
      "message": "NVIDIA 포트폴리오 전체 비중 37.46% — 단일 종목 한도 30% 초과, 신규 매수 제한 검토" }
  ]
}
```

### list_stocks

모니터링·목표 관리 대상 종목(`stocks`, 1종목 1행)을 합산 평가액 내림차순(미보유 종목은 목표 비중 내림차순)으로 돌려줍니다.
보유 중인 종목은 자동으로 `stocks`에 포함되며, 미보유 관심·목표 종목도 함께 조회됩니다.

| 인자 | 타입 | 설명 |
|---|---|---|
| `asset_class` | string | 자산군 코드 정확히 일치 (대소문자 무시) |
| `sector` | string | 해당 섹터에 기여 비중을 배정한 종목만 (이름 정확히 일치, 대소문자 무시) |
| `held` | boolean | `true` = 보유 중인 종목만, `false` = 미보유 모니터링 종목만 |
| `has_target` | boolean | `true` = 목표 비중(`target_weight`)이 설정된 종목만, `false` = 미설정 종목만 |
| `query` | string | 종목명·티커·메모·태그 부분 일치 |

응답: `count`, `held_count`, `unheld_count`, `total_value_krw`, `stocks[]`.

| 필드 | 설명 |
|---|---|
| `id`, `name`, `symbol`, `note` | 종목 기본 정보 (`id` = `stocks.id`) |
| `asset_class`, `asset_class_name` | 자산군 코드와 이름 |
| `sector_allocations[]`, `sector` | 섹터별 `{sector, weight}` 목록. `weight`는 종목 내 %. 호환 필드 `sector`는 비중이 가장 큰 섹터 이름이며 미배정이면 null |
| `held`, `holding_count`, `holding_ids[]`, `accounts[]` | 보유 여부, 보유 행 수(0이면 `delete_stocks` 가능), 연결된 보유 id 목록, 보유 계좌 표시 이름 |
| `value_krw`, `weight`, `weight_in_equity` | 계좌 합산 원화 평가액(미보유면 0), 포트폴리오 전체 비중, 위험자산 내 비중 |
| `target_weight`, `target_value`, `gap_value`, `diff_pp`, `status` | 종목 목표 비중·목표 금액·부족액(양수=부족)·비중 차이·상태 |
| `exposures[]`, `strategy_tags[]` | 보조 노출, 전략 태그 |
| `updated_at` | 마지막 수정 시각(UTC) |

### list_holdings

실제 보유 잔고를 원화 평가액 내림차순으로 돌려줍니다(계좌별 한 행).

| 인자 | 타입 | 설명 |
|---|---|---|
| `stock_id` | integer | 특정 종목(`stocks.id`)의 보유 행만 |
| `asset_class` | string | 자산군 코드가 **정확히 일치**하는 종목만 (대소문자 무시) |
| `sector` | string | 해당 섹터에 기여 비중을 배정한 종목만 (이름 정확히 일치, 대소문자 무시) |
| `owner` | string | 소유자가 정확히 일치하는 종목만 |
| `account_id` | integer | 이 계좌의 종목만 |
| `account_type` | string | 계좌 종류가 일치하는 종목만. 코드(`isa`) 또는 이름(`ISA`, `연금저축`). 알 수 없는 값이면 결과 없음 |
| `query` | string | 종목명·티커·메모에 **부분 일치**하는 종목만 |

모든 인자는 선택이며, 여러 개를 주면 모두 만족하는 행만 돌려줍니다.

응답은 `count`, `total_value_krw`(필터에 해당하는 보유 행 전체 평가액 합계), `holdings[]`입니다. 섹터별 배정 금액은 `get_portfolio_summary`에서 확인할 수 있습니다.

| 필드 | 설명 |
|---|---|
| `id`, `stock_id`, `name`, `symbol`, `owner`, `note` | 보유 행 id, 소속 종목 id(`stocks.id`), 기본 정보 |
| `account_id`, `account`, `account_type` | 보유 계좌 id, 표시 이름(`미래에셋증권 ISA 123-45-678901`), 종류 코드. 계좌 미지정이면 모두 `null` |
| `asset_class`, `asset_class_name` | 자산군 코드와 이름 |
| `sector_allocations[]`, `sector` | 소속 종목의 섹터별 `{sector, weight}` 목록과 호환 필드(최대 비중 섹터) |
| `currency`, `quantity`, `price`, `market_value` | 보유 통화 기준 값 (`quantity`·`price`는 없을 수 있음) |
| `fx_rate`, `value_krw` | 적용 환율, 원화 평가액 |
| `weight`, `weight_in_equity` | 포트폴리오 전체 대비, 위험자산 내 비중 |
| `target_weight`, `diff_pp` | 소속 종목의 목표 비중과 합산 비중 대비 차이 (설정한 경우만) |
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
    "sector_allocations": [{"sector": "Energy", "weight": 100}],
    "currency": "USD", "quantity": null, "price": null, "market_value": 1063.0499716498496,
    "fx_rate": 1363.6612, "value_krw": 1449640.0, "weight": 1.94, "weight_in_equity": 2.24,
    "target_weight": null, "diff_pp": null, "exposures": [], "strategy_tags": [], "note": null,
    "updated_at": "2026-11-11 12:38:50"
  }]
}
```

### get_onboarding_status

인자를 생략하거나 빈 객체를 보냅니다. 가족 조회를 허용해도 본인 원장의 메모와 섹터만 한 트랜잭션에서 읽습니다. 외부 조회나 저장은 하지 않으며 메모 원문, 계좌와 잔고는 반환하지 않습니다.

```json
{"jsonrpc":"2.0","id":20,"method":"tools/call","params":{"name":"get_onboarding_status","arguments":{}}}
```

두 섹터 중 한 곳에만 비교 ETF를 등록한 예입니다. 다음은 `content[0].text`를 JSON으로 읽은 값입니다.

```json
{
  "scope": "personal",
  "current_step": 3,
  "total_steps": 4,
  "steps": {
    "investment_philosophy": "completed",
    "sectors": "completed",
    "benchmark_etfs": "partial",
    "investment_report": "pending"
  },
  "sector_count": 2,
  "missing_benchmark_sectors": ["전력망"],
  "next_action": "setup_benchmarks",
  "guidance": "get_strategy로 기존 설정을 확인하고 미설정 섹터의 후보를 list_etf_benchmarks로 찾으세요. 비교 근거와 출처·기준일을 한 표로 제시하고 나중에 수정할 수 있음을 알린 뒤 승인한 변경만 upsert_sectors 한 번으로 저장하세요."
}
```

각 단계의 상태는 독립적으로 계산합니다. `current_step`은 처음 남은 단계이고 `next_action`은 대화 분기용 값입니다. 이 값 자체는 도구 이름이 아닙니다.

| 단계 | `next_action` | 판정 기준 |
|---|---|---|
| 1 | `define_philosophy` | `settings.notes`가 비었거나 공백뿐이면 `pending`. 그 밖에는 `completed`로 보고 실제 투자 원칙은 `get_strategy`로 확인 |
| 2 | `design_sectors` | 등록한 섹터가 없으면 `pending`, 하나 이상이면 `completed` |
| 3 | `setup_benchmarks` | 비교 ETF를 등록한 섹터가 없으면 `pending`, 일부만 있으면 `partial`, 모든 섹터에 있으면 `completed` |
| 4 | `investment_report` | 앞 세 단계가 모두 끝나면 `ready`, 그 밖에는 `pending`. 보고서 작성 여부는 기록하지 않음 |

설정을 지우면 해당 단계가 다시 열립니다. `missing_benchmark_sectors`에는 비교 ETF가 없는 섹터 이름을 설정 화면 순서로 담습니다. 적절한 ETF가 없거나 사용자가 보류한 섹터는 비워 두고 현재 대화에서 보고서로 넘어갈 수 있습니다.

### get_strategy

목표 설정 전체를 돌려줍니다. 인자는 없습니다. 투자 판단을 돕기 전에 `settings.notes`의 전략 원칙을 먼저 확인하도록
`initialize`의 `instructions`에 안내되어 있습니다.

| 필드 | 설명 |
|---|---|
| `settings` | 설정·한도 규칙·전략 메모 |
| `fx_rates[]` | 환율 |
| `asset_classes[]` | `code`, `name`, `target_weight`, `tolerance_pp`, `sort_order` |
| `asset_class_target_sum` | 자산군 목표 합계 |
| `sectors[]` | `id`, `name`, `description`, `benchmark_etfs`, `target_weight`, `max_weight`, `tolerance_pp`, `sort_order` |
| `sector_target_sum` | 섹터 목표 합계 |
| `sector_groups[]` | `id`, `name`, `description`, `sectors[]`, `target_weight`, `max_weight` |

### get_sector_change_history

종목의 섹터 비중 변경 이력을 최신순으로 돌려줍니다.

| 인자 | 타입 | 기본값 | 설명 |
|---|---|---|---|
| `stock_id` | integer | — | 특정 종목(`stocks.id`)만 |
| `limit` | integer | 50 | 1~500 (범위를 벗어나면 잘라서 적용) |

응답의 `changes[]`에 `id`, `stock_id`, `stock_name`, `from_sector_allocations[]`, `to_sector_allocations[]`, `reason`, `changed_at`(UTC)이 있습니다. 호환 필드 `from_sector`, `to_sector`는 변경 전후 최대 비중 섹터 이름이며 빈 목록이면 `null`입니다.
한 종목의 섹터 비중 변경은 한 건으로 기록됩니다. 이전 단일 섹터 이력은 100% 항목으로 조회되며 종목을 삭제해도 이력은 남습니다.

### list_accounts

등록된 증권 계좌를 원화 평가액 내림차순으로 돌려줍니다(보유 잔고가 없는 계좌 포함). 인자는 없습니다.
계좌 생성·삭제는 REST API(`/api/accounts`)로 처리하며, [`import_holdings_xlsx`](#import_holdings_xlsx)에서 `account_number`를 지정할 때 여기의 값을 참고합니다.

응답: `accounts[]`, `unassigned_account_value`(계좌 미지정 종목 금액). 계좌 필드:

| 필드 | 설명 |
|---|---|
| `id` | 계좌 id |
| `company` | 증권회사 |
| `account_number` | 계좌번호 (입력한 형식 그대로) |
| `account_type`, `account_type_name` | 계좌 종류 코드와 이름 (아래 표) |
| `updated_at` | 마지막 수정 시각(UTC) |
| `last_synced_at` | 마지막 보유종목 반영 시각 또는 웹에서 가져온 엑셀의 기준 시각 (RFC 3339, UTC). 기록이 없으면 `null` |
| `holding_count`, `value`, `weight` | 이 계좌의 종목 행 수, 원화 평가액, 포트폴리오 전체 대비 비중 |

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

### upsert_stocks

모니터링·목표 관리 종목(`stocks`, 1종목 1행)을 추가하거나 분류·목표·메타데이터를 수정합니다. 여러 건을 한 번에 보낼 수 있고 **전부 한 트랜잭션**입니다(하나라도 실패하면 아무것도 저장되지 않음).
보유 수량·가격·평가액·계좌 같은 잔고 팩트는 수정하지 않으며, 미보유 관심/목표 종목을 등록하거나 기존 보유 종목의 분류·목표·태그·메모를 관리하는 데 씁니다.

| 필드 | 타입 | 새 종목 | 설명 |
|---|---|---|---|
| `id` | integer | — | 있으면 해당 종목(`stocks.id`) 수정, 없으면 `symbol`/`name`으로 매칭해 수정하거나 새로 생성 |
| `name` | string | **필수** | 종목명 |
| `symbol` | string \| null | | 티커 (예: `NVDA`, `TSM`, `005930.KS`, `7974.T`). **대문자로 저장**, 엑셀 임포트·시세 갱신 매칭 키 |
| `asset_class` | string | **필수** | 자산군 코드 (`equity`, `cash`, `gold`, `bond` 또는 추가한 코드) |
| `sector_allocations` | object[] \| null | | `{sector, weight}` 목록으로 전체 교체. `sector`는 등록된 섹터 이름이며 `weight`는 0 초과 100 이하의 % |
| `sector` | string \| null | | 호환 입력. 섹터 한 곳에 100% 배정하며 `sector_allocations`와 함께 보낼 수 없음 |
| `target_weight` | number \| null | | 종목 목표 비중(포트폴리오 전체 대비 %, 0~100). 미보유 종목도 목표 금액·부족액(`gap_value`) 계산에 사용 |
| `exposures` | string[] | | 보조 노출 태그. **보내면 전체 교체** (공백 제거, 중복 제거) |
| `strategy_tags` | string[] | | 전략 태그. 보내면 전체 교체 |
| `note` | string \| null | | 분류 이유·투자 논리·모니터링 메모 |
| `sector_change_reason` | string | | 기존 종목의 섹터 배정이나 기여 비중이 바뀔 때 **필수** |

규칙:

- 이름이 같은 후보가 여러 개면 `id` 또는 기존 `symbol`로 특정하세요. 이름만 보낸 요청은 거절합니다.
- **수정은 보낸 필드만 바뀝니다.** `{"id": 1, "target_weight": 12}`는 목표 비중만 바꿉니다.
- **섹터 기여 비중**은 `equity` 종목에 입력할 수 있습니다. 섹터 이름은 대소문자를 구분하지 않으며 한 목록에 같은 섹터를 한 번만 등록할 수 있습니다. 합계는 100% 이하여야 하며 남은 비중은 미분류로 집계됩니다. 빈 배열 또는 `null`을 보내면 배정을 모두 비웁니다. 다른 자산군으로 바꾸면 기존 배정도 비워집니다.
- **섹터 변경 이력**엔 기존 종목의 변경 전후 비중, 사유, 시각이 남습니다. 기여 비중만 바꾸거나 자산군 변경으로 배정을 비울 때도 사유가 필요합니다.
- **자동 연동**: 미보유 상태로 등록해 둔 종목을 나중에 실제 매수해 엑셀 임포트(`import_holdings_xlsx`)나 보유 API(`/api/holdings`)로 반영하면 `symbol`(또는 이름)로 자동 매칭되어 설정해 둔 섹터·목표·메모가 그대로 이어집니다.

응답: `saved[]`(저장된 종목, [list_stocks](#list_stocks)와 같은 필드), `warnings[]`.

```jsonc
// 미보유 모니터링·목표 종목 추가
{"stocks": [{"name": "TSMC", "symbol": "tsm", "asset_class": "equity",
             "sector": "AI Infrastructure", "target_weight": 4, "note": "조정 시 분할매수 후보"}]}

// 기존 종목의 섹터 기여 비중을 전체 교체
{"stocks": [{"id": 26, "sector_allocations": [{"sector": "AI Infrastructure", "weight": 60}, {"sector": "Energy", "weight": 30}],
             "sector_change_reason": "사업 부문별 노출 반영"}]}

// 종목 목표 비중 지우기
{"stocks": [{"id": 1, "target_weight": null}]}
```

### delete_stocks

| 인자 | 타입 | 설명 |
|---|---|---|
| `ids` | integer[] | **필수**, 1개 이상 (`stocks.id`) |

모니터링·목표 종목을 삭제합니다. **연결된 보유 주식이 0일 때만 성공**하며, 보유 잔고가 남아 있는 종목은 삭제할 수 없습니다.
없는 id가 하나라도 있으면 전체가 취소됩니다. 응답: `deleted[]` — `"TSMC (id=33)"` 형식. 섹터 변경 이력은 남습니다.

### upsert_asset_classes

Level 1 자산군의 목표를 설정하거나 새 자산군을 추가합니다.

| 필드 | 타입 | 설명 |
|---|---|---|
| `code` | string | **필수**. 영문 소문자·숫자·`_` (기존: `equity`, `cash`, `gold`, `bond`) |
| `name` | string | 표시 이름. 새 자산군이면 필수 |
| `target_weight` | number | 포트폴리오 전체 대비 목표 (0~100) |
| `tolerance_pp` | number \| null | 허용 범위(%p). `null`이면 `settings.rebalance_band_pp` 사용 |
| `sort_order` | integer | 표시 순서 (새 자산군 기본값: 맨 뒤) |

목표 합계가 100%가 아니어도 저장하고 `warnings`로 알립니다. 여러 번에 나눠 고칠 수 있게 하기 위해서이며,
한 번에 바꾸려면 모든 자산군을 한 호출에 보내면 됩니다. 응답: `asset_classes[]`(전체), `warnings[]`.

```json
{"asset_classes": [{"code": "equity", "target_weight": 75}, {"code": "bond", "target_weight": 15}]}
```

`equity`는 섹터를 가지는 유일한 자산군이므로 코드를 바꾸거나 지울 수 없습니다.

### upsert_sectors

Level 2 섹터의 목표(주식 위험자산 내부 %)·점검 상한·설명을 설정하거나 새 섹터를 만듭니다.
`name`으로 기존 섹터를 찾고(대소문자 무시), 없으면 새로 만듭니다.

| 필드 | 타입 | 설명 |
|---|---|---|
| `name` | string | **필수**. 찾을 섹터 이름 (없으면 이 이름으로 생성) |
| `new_name` | string | 이름 변경 (다른 섹터와 겹치면 오류) |
| `description` | string | 설명 (분류 기준 등) |
| `benchmark_etfs` | string[] | 웹 비교 탭 순서대로 ETF 코드 목록을 교체. 생략하면 유지, `[]`로 전체 해제. 예시 `["SOXX","091160"]` |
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

여러 섹터의 합산 비중을 점검하는 그룹을 만들거나 수정합니다(예: AI 합산 상한 51%, 에너지·전력·원자력 목표 12%/상한 15%).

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

자산군·섹터·섹터 그룹을 삭제합니다. 세 목록 모두 선택이지만 최소 하나는 있어야 합니다.

| 필드 | 타입 | 제약 |
|---|---|---|
| `sector_groups` | string[] | 그룹 이름 |
| `sectors` | string[] | **종목(`stocks`)이 배정된 섹터는 삭제 불가** (먼저 [upsert_stocks](#upsert_stocks)로 옮겨야 함). 그룹 구성에서도 빠짐 |
| `asset_classes` | string[] | 종목(`stocks`)이 있는 자산군과 `equity`는 삭제 불가 |

그룹 → 섹터 → 자산군 순서로 처리하고, 하나라도 실패하면 전체가 취소됩니다.
응답: `deleted[]`(`"섹터: Mobility"` 형식), `warnings[]`(삭제 후 목표 합계 경고).

### update_settings

보낸 필드만 바꿉니다. **평가 기준일(`valuation_date`)은 사실 데이터이므로 MCP `update_settings`에서 수정할 수 없습니다** (`/api/market-data` 또는 `import_holdings_xlsx` 사용).

| 필드 | 타입 | 설명 |
|---|---|---|
| `title` | string | 포트폴리오 제목 |
| `strategy_revised_at` | string \| null | 자산배분 전략 개정일 `YYYY-MM-DD` |
| `single_holding_max_weight` | number | 단일 종목 포트폴리오 전체 비중 상한(%, 기본 30) |
| `holding_buy_stop_pp` | number | 종목 목표 대비 이만큼 넘으면 신규 매수 중단 검토(%p, 기본 3) |
| `holding_rebalance_pp` | number | 종목 목표 대비 이만큼 넘으면 리밸런싱 검토(%p, 기본 5) |
| `rebalance_band_pp` | number | 자산군·섹터·그룹 기본 허용 범위(%p, 기본 5) |
| `notes` | string | 전략 원칙·점검 규칙 (markdown, **전체 교체**) |

응답: `settings`. `notes`는 대시보드의 '전략 원칙 · 점검 규칙' 카드에 그대로 보입니다.
일부만 고치려면 [get_strategy](#get_strategy)로 현재 내용을 읽은 뒤 수정본 전체를 보내세요.

### import_holdings_xlsx

stdio에서 사용할 수 있습니다. 웹에서는 **설정 → 엑셀 가져오기**를 사용합니다.

증권사에서 내려받은 잔고 파일의 경로를 읽어 **이미 등록된 계좌**의 보유 잔고를 동기화합니다.
서식을 자동 감지합니다. KB증권은 XLSX와 CSV, 미래에셋증권은 XLS, 메리츠증권·삼성증권·신한투자증권 및 일반 서식은 XLSX를 지원합니다. **동일 계좌번호 내의 기존 보유 행은 모두 덮어쓰고 파일에 없는 보유 행은 삭제**합니다.

| 필드 | 타입 | 설명 |
|---|---|---|
| `file_path` | string | **필수**. 가져올 `.xlsx`, `.xls`, `.csv` 파일의 서버 로컬 경로 |
| `account_number` | string \| null | 파일 내에 계좌번호가 없을 때(미래에셋·신한 등) 지정할 등록 계좌번호 ([list_accounts](#list_accounts) 참고) |
| `company` | string \| null | 증권사명 (파일 내 증권사명이 없거나 강제 지정할 때) |
| `dry_run` | boolean | `true`이면 변경 내역과 `preview_id`를 반환하고 DB 트랜잭션을 롤백 (기본 `false`) |
| `preview_id` | string | 미리보기 결과를 검토한 뒤 같은 인자와 함께 전송. 파일의 파싱 결과, 원장, 판정 또는 예상 변경이 달라지면 반영을 취소 |
| `valuation_date` | string | 평가 기준일 `YYYY-MM-DD` (생략하면 오늘 날짜로 갱신) |

규칙:
- **동기화 기록**: 경로로 가져온 엑셀은 서버가 잔고를 반영한 시각을 계좌의 마지막 동기화로 기록합니다.
- **계좌 생성 차단**: MCP에서는 새 계좌를 자동 생성하지 않습니다(`allow_new_account = false`). 등록되지 않은 계좌가 나오면 오류를 돌려주며, 신규 계좌 등록은 REST API(`POST /api/accounts`)나 웹/CLI로 먼저 진행해야 합니다.
- **계좌 동기화와 종목 보존**: 파일에 없는 기존 보유 행(`holdings`)은 전량 매도로 간주해 삭제하지만, 소속 종목(`stocks`)의 분류·목표 비중·태그·메모는 유지되어 미보유 모니터링 상태로 남습니다.
- 파일 코드와 계좌별 확인 기록, 증권사별·공통 별칭을 대조합니다. 충돌하거나 후보가 여러 개면 자동 선택을 보류합니다. 재가져오기에서 티커가 빠져도 같은 계좌·통화의 확인 기록을 재사용합니다. 다른 원장의 분류·목표·메모는 가져오지 않습니다.
- 미확인 주식은 원본으로 저장합니다. **설정 → 종목 관리**에서 모든 사용자가 자기 원본을 시세로 확인하거나 같은 원장의 대표에 연결할 수 있습니다. 조회 시 잔고 ID는 유지하고 분류는 대표 종목 기준으로 반환합니다. 공통 별칭으로 직접 공유하는 작업은 시스템 관리자만 가능합니다.
- 먼저 `dry_run: true`로 계좌별 누락·중복·충돌을 확인하세요. 승인한 미리보기의 `preview_id`를 `dry_run: false`와 함께 보내세요. 확인 번호를 생략하는 기존 직접 반영 방식도 지원합니다.

응답에는 `dry_run`, 미리보기 시 `preview_id`, `valuation_date`, `broker_format`, `accounts[]`(계좌 식별 정보, `total`, `inserted`, `updated`, `deleted`, `created_stocks`, `holdings[]`, `changes[]`, `duplicate_groups[]`), `unresolved_stocks[]`(미연결·무티커 보유 주식 원본명), `warnings[]`가 포함됩니다. `changes[]`에는 적용 전후 수량·평가액, 원본명과 티커, 매칭 종목, 근거, 중복 여부와 충돌 사유가 있습니다. `duplicate_groups[]`는 중복 의심 행의 종목·통화별 수량과 평가액을 합산합니다. 일부 수량이 없으면 합계 수량은 `null`입니다.

## 7. 자주 쓰는 작업 흐름

자연어로 요청하면 클라이언트가 아래 도구를 호출합니다.

| 요청 예 | 도구 호출 |
|---|---|
| "뭐부터 시작하지? 지난번 설정을 이어서 도와줘" | `get_onboarding_status` → `get_strategy` → 아직 정하지 않은 항목부터 대화 |
| "전력망 섹터의 투자 철학에 맞는 ETF를 찾아줘" | `prompts/get`으로 `find_sector_etfs`에 `{"sector":"전력망"}` 전달 |
| "전력망 섹터에 편입할 후보를 찾아줘" | `get_strategy` → `list_etf_benchmarks` 및 `query_kb` → 후보별 근거 확인 → 관심 등록 승인 후 `upsert_stocks` |
| "반도체 ETF와 비교해서 조정안을 보여줘" | `compare_sector_etf` → `preview_sector_allocation` → 사용자가 승인한 경우 `apply_sector_allocation` |
| "TSMC를 AI Infrastructure에 목표 비중 4%로 관심 종목에 추가해줘" | `upsert_stocks` (새 미보유 모니터링 종목) |
| "관심 종목 중 아직 안 산 것들 부족액 보여줘" | `list_stocks` (`held: false`) |
| "전량 매도해서 보유가 0인 종목 정리해줘" | `list_stocks` (`held: false`) → `delete_stocks` |
| "방금 내려받은 KB증권 엑셀 반영해줘" (stdio) | `list_accounts` → `import_holdings_xlsx` (`dry_run: true`) → `import_holdings_xlsx` (`dry_run: false`와 확인한 `preview_id`) |
| "연금저축 계좌에 뭐 있어?" | `list_holdings` (`account_type: "연금저축"`) |
| "자동차·모빌리티 섹터를 3%로 만들고 Etc를 1%로 줄여줘" | `upsert_sectors` → (현대차 이동 시) `upsert_stocks` + `sector_change_reason` |
| "지금 신규 자금은 어느 섹터/종목부터 검토해야 해?" | `get_strategy`(원칙 확인) + `get_portfolio_summary`(gap_value, alerts) + `list_stocks` (`has_target: true`) |

**사실(원장) 데이터 갱신 (REST API)**

- 계좌 추가·수정·삭제: `POST /api/accounts`, `DELETE /api/accounts` (또는 `DELETE /api/accounts/<id>`)
- 시세·환율·평가 기준일 갱신: `POST /api/market-data`
- 보유 잔고 직접 추가·수정·삭제: `POST /api/holdings`, `DELETE /api/holdings` (또는 `DELETE /api/holdings/<id>`)

## 8. 구현 메모

| 파일 | 역할 |
|---|---|
| [server/src/mcp/onboarding.rs](../server/src/mcp/onboarding.rs) | 본인 원장에 저장된 투자 전략의 진행 단계 판단 |
| [server/src/mcp/prompts.rs](../server/src/mcp/prompts.rs) | 프롬프트 목록과 투자 전략 설정·원장별 ETF 탐색 메시지 생성 |
| [server/src/mcp.rs](../server/src/mcp.rs) | JSON-RPC 처리, `tools/list` 정의(`tool_definitions`), 도구 실행, stdio 전송 |
| [server/src/web.rs](../server/src/web.rs) | `/mcp` 라우트, Origin·토큰 검사(`McpAccess`) |
| [server/src/ops.rs](../server/src/ops.rs) | 쓰기 작업과 입력 검증 (트랜잭션 단위) |
| [server/src/summary.rs](../server/src/summary.rs) | 비중·상태·경고 계산 (GraphQL과 공유) |

- MCP SDK 없이 직접 구현했습니다. 도구와 프롬프트를 제공하는 stateless 서버로, Rocket 라우트에 바로 붙일 수 있기 때문입니다.
- **도구를 추가하려면**: `ops.rs`에 작업 함수 → `mcp.rs`의 `run_tool`에 분기와 실행 함수 → `tool_definitions`에 이름·설명·`inputSchema`·annotations
  → 이 문서의 [6장](#6-도구-레퍼런스) 순서로 고칩니다. 입력 스키마는 직접 작성하므로 `ops.rs`의 입력 구조체와 필드가 일치하는지 확인하세요.
- 입력 구조체의 nullable 필드는 `Option<Option<T>>` + `nullable` 역직렬화기로 '생략'과 `null`을 구분합니다.
- 응답 JSON은 `summary.rs`/`model.rs` 구조체의 serde 직렬화 결과이므로, 필드를 추가하면 MCP와 GraphQL 응답에 함께 나타납니다.
