# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## 프로젝트 개요

가족 포트폴리오의 종목(모니터링·분류·목표)과 계좌별 보유 잔고·평가액을 SQLite에 저장하고 비중·상태·경고를 계산하는 시스템입니다. **매매·주문 기능은 없습니다.**
Rust 실행 파일 하나(`server/`)가 React 대시보드 정적 파일(`/`), 읽기 전용 GraphQL(`/api/graphql`), REST 쓰기 API(`/api/*`), MCP 서버(HTTP `/mcp`, stdio `mcp` 명령)를 함께 제공합니다.
도메인 규칙(자산군 → 섹터 → 종목 3단계, `stocks` vs `holdings`, 상태값, 경고 규칙)은 루트 `README.md`에, seed 데이터의 출처는 `example/portfolio_allocation_strategy.md`에 있습니다.

코드 주석, 문서, UI 문구는 모두 **한국어**로 씁니다.

## 명령

**서버 명령은 반드시 `server/`에서 실행합니다.** `Rocket.toml`의 상대 경로(`data/portfolio.db`, `../web/dist`)가 실행 위치 기준으로 풀리기 때문에, 다른 곳에서 실행하면 빈 DB가 새로 생깁니다.

```bash
# server/  (Rust 1.88 이상, edition 2024)
cargo run                          # = serve, http://127.0.0.1:8000
cargo run -- seed [--force]        # 예제 데이터 입력 (--force: 기존 데이터·설정을 지우고 다시 입력)
cargo run -- mcp                   # MCP stdio 서버
cargo run -q -- schema             # GraphQL SDL 출력 (DB 접근 없음)
cargo run -- <명령> --db <path>    # DB 경로 지정 (database_path 설정보다 우선)
cargo clippy                       # 경고 0개 유지

# web/
npm run dev                        # :5173, /api 를 :8000 으로 프록시 (서버가 떠 있어야 데이터가 보임)
npm run build                      # tsc --noEmit 타입 검사 → vite build → web/dist (서버 재시작 없이 반영)
```

서버의 `cargo test --offline --locked`는 임시 DB에서 OAuth, 가족 권한, 통합 집계와 원장 처리를 확인합니다. OAuth와 KB 테스트는 로컬 테스트 서버를 사용합니다.
수정 후 스모크 테스트는 **실제 DB(`server/data/portfolio.db`)를 건드리지 않도록 임시 DB**로 합니다.

```bash
rm -f /tmp/smoke.db* && cargo run -q -- seed --db /tmp/smoke.db
echo '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_portfolio_summary"}}' \
  | cargo run -q -- mcp --db /tmp/smoke.db 2>/dev/null
# → total_value 74728665, equity_value 64841318 (예제 문서와 1원 이내)
```

## 아키텍처

### 서버 계층 (`server/src`)

```
web.rs (Rocket 라우트, AppConfig, McpAccess 가드)
 ├─ graphql.rs (Query만, 읽기 전용) ─┐
 └─ mcp.rs (JSON-RPC 직접 구현) ─────┼─▶ summary.rs (계산, 순수 함수) ─┐
                                     └─▶ ops.rs (쓰기·검증·트랜잭션) ──┴─▶ model.rs ─▶ entity/* ─▶ SQLite
```

- 웹은 `auth.rs`에서 Google 세션을 확인하고 `family.rs`에서 개인 원장 또는 가족 통합 범위를 선택합니다. 기본 범위는 개인이며 가족 조회에서도 로그인한 사용자의 전략을 적용합니다. HTTP MCP는 인증한 계정의 원장을 사용하고 가족 조회를 허용한 연결에만 합산 수량·요약을 제공합니다.
- **요청마다 해당 범위를 다시 읽습니다.** `model::load_portfolio`가 해당 원장의 데이터를 읽고 `summary::compute`가 메모리에서 환산·집계·경고를 계산합니다. 원장 데이터는 캐시하지 않으므로 다른 프로세스(stdio MCP)가 쓴 내용도 다음 요청에 바로 보입니다.
- **쓰기 역할 분리**:
  - **사실(원장) 데이터**(계좌 CRUD, 시세·환율·평가 기준일, 보유 잔고 원장 CRUD)은 **REST API(`/api/accounts`, `/api/market-data`, `/api/holdings`) 전용**이며 MCP에 노출하지 않습니다.
  - **MCP 도구**는 조회(개인 12개, 가족 조회 동의 시 14개), 모니터링·목표 종목(`upsert_stocks`, `delete_stocks`), 전략·설정(`apply_sector_allocation`, `upsert_*`, `delete_strategy_items`, `update_settings` — `valuation_date` 제외), 증권사 엑셀 동기화(`import_holdings_xlsx` — 기존 등록 계좌만 허용, `dry_run` 지원)만 제공합니다.
  - 웹 설정 화면은 `/api/allocation/*`, `/api/stocks`, `/api/strategy/*`, `/api/family/strategy`를 사용합니다. 섹터 상세에서 ETF 구성종목을 관심종목에 추가할 때는 `/api/sectors/<id>/watchlist`를 사용합니다. GraphQL은 `EmptyMutation`으로 읽기 전용을 유지합니다.
- **종목(`stocks`)과 보유 잔고(`holdings`) 분리**: `stocks`는 1종목 1행(모니터링·분류·목표·태그·메모, 미보유 종목 포함), `holdings`는 계좌별 보유 잔고 팩트(같은 원장의 종목을 참조하는 복합 외래 키). `delete_stocks`는 보유 주식이 0일 때만 성공합니다.
- **응답 타입은 MCP와 GraphQL이 공유합니다.** `summary.rs`·`model.rs`의 구조체는 serde(MCP, snake_case)와 `SimpleObject`(GraphQL, camelCase)를 함께 derive하므로 필드 하나를 추가하면 양쪽에 나타납니다. Rust 문서 주석(`///`)이 GraphQL description이 됩니다.
- **SeaORM 엔티티에 Relation이 없습니다.** 조인은 `model.rs`/`summary.rs`에서 Rust로 합니다. 스키마의 원본은 `migrations/*.sql`이고 `entity/*`는 그것을 옮겨 적은 것입니다.

### DB 연결과 트랜잭션 (`db.rs`)

- 원장들은 DB 연결 풀 하나를 공유합니다. SQLite는 **연결 1개**(쓰기 직렬화), WAL, `busy_timeout` 5초, `foreign_keys` ON. 웹 서버와 stdio MCP 프로세스가 같은 파일을 동시에 씁니다.
- 쓰기 도구 호출 하나 = 트랜잭션 하나. **트랜잭션 안에서는 반드시 `&txn`을 쓰고 `db`(풀)를 쓰지 않습니다** — 연결이 하나뿐이라 교착됩니다. 그래서 `model.rs`·`ops.rs` 함수는 `C: ConnectionTrait` 제네릭입니다.
- 읽기·쓰기 함수는 `PortfolioDb`의 원장 ID를 제공합니다. 마이그레이션은 SQLite의 `PRAGMA user_version` 및 MySQL의 `schema_migrations`를 사용하며 기존 SQL 파일을 유지하고 새 파일을 추가합니다.

### 앱이 보장하는 무결성

다음 규칙은 DB 제약이 아니라 `ops.rs`에서만 지켜집니다. 쓰기 경로를 추가할 때 우회하지 않도록 주의하세요(`sqlite3` 직접 수정도 우회에 해당).
섹터 기여 비중은 `equity` 종목에 지정하며 종목별 합계는 100% 이하여야 합니다. 남은 비중은 미분류로 집계합니다. 비중 변경 시 사유와 변경 전후 비중을 같은 트랜잭션에서 `sector_changes`에 기록합니다. `quantity`·`price`가 모두 있으면 `market_value = quantity × price`, KRW 환율 = 1 고정, `equity` 자산군 삭제 금지, `symbol` 대문자·태그 정규화. 자산군·섹터 목표 합계는 100%와 차이가 있으면 경고합니다.

### MCP (`mcp.rs`)

SDK 없이 직접 구현한 stateless JSON-RPC 서버로 도구와 `start_onboarding`, `find_sector_etfs` 프롬프트(`mcp/prompts.rs`)를 제공합니다. 도구를 추가하는 순서: `ops.rs`에 작업 함수 → `mcp.rs`의 `run_tool` 분기와 실행 함수 → `tool_definitions`에 `inputSchema`·annotations.
`inputSchema`는 손으로 쓰므로 `ops.rs` 입력 구조체 필드와 일치하는지 직접 확인해야 합니다. 입력의 nullable 필드는 `Option<Option<T>>` + `nullable` 역직렬화기로 '생략'과 `null`을 구분합니다.

### 웹 대시보드 (`web/src`)

- `api.ts`의 `DASHBOARD_QUERY`로 원장 현황을 한 번에 받고 30초마다 다시 읽습니다. 시총과 ETF 비교 자료는 섹터 상세나 설정에서 필요할 때 별도로 요청합니다. 계산은 모두 서버가 하고 웹은 표시만 합니다(원화 값을 웹에서 다시 계산하지 않음).
- `api.ts`의 타입은 서버 스키마를 **손으로 옮긴 것**입니다. `npm run build`는 쿼리 문자열이 서버 스키마와 맞는지 검사하지 않으므로 GraphiQL(`/api/graphiql`)이나 `cargo run -q -- schema`로 확인하세요.
- 런타임 의존성은 `react`, `react-dom`뿐입니다. 차트는 `components/Charts.tsx`의 HTML/CSS 컴포넌트, GraphQL은 `fetch`로 직접 호출합니다. 라이브러리를 추가하지 마세요.
- 숫자는 `format.ts` 함수로만 표시합니다(음수 부호는 `−` U+2212). 색은 `styles.css`의 CSS 변수 토큰으로만 참조하고(라이트/다크 별도 값), 상태는 색만 쓰지 말고 `StatusBadge`/`LevelBadge`(아이콘 + 라벨)로 표시합니다. 차트에는 같은 값을 볼 수 있는 표를 함께 둡니다.
- 정적 파일 서버에 SPA fallback이 없어 경로 기반 화면을 추가하려면 서버 수정이 필요합니다.

## 변경 시 함께 고칠 것

스키마·타입·도구는 여러 곳에 손으로 옮겨 적혀 있어 한 곳만 고치면 어긋납니다.

- **컬럼 추가**: `server/README.md` 8장의 체크리스트를 따릅니다(마이그레이션 → `entity` → `model.rs` → `ops.rs` 입력·병합·`ActiveModel` 리터럴 → `summary.rs` View → `mcp.rs` `inputSchema` → `web/src/api.ts`). `ActiveModel`을 모든 필드를 적어 만들기 때문에 빠뜨리면 컴파일 오류로 드러납니다.
- **문서**: DB 스키마는 `server/README.md`(ERD·테이블 상세), 도구는 `docs/mcp.md` 6장, GraphQL 타입을 바꾸면 `cargo run -q -- schema` 출력으로 `docs/graphql.md` 부록을 교체합니다.
- **웹 수정 후**: `npm run build` 타입 오류 0개, dev 서버에서 라이트·다크 모드와 좁은 폭(1080px·760px 이하) 확인.
