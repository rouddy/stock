# GraphQL API

웹 대시보드가 쓰는 **읽기 전용** API 문서입니다. 데이터 변경은 REST API([server/README.md](../server/README.md#52-라우트))와 [MCP 도구](mcp.md)로 합니다.
상태값·경고·목표 금액 계산 규칙은 [README의 데이터 규칙](../README.md#데이터-규칙)을 참고하세요.

- [1. 개요](#1-개요)
- [2. 요청 방법](#2-요청-방법)
- [3. Query 레퍼런스](#3-query-레퍼런스)
- [4. 주요 타입](#4-주요-타입)
- [5. 값 규칙](#5-값-규칙)
- [6. 예시 쿼리](#6-예시-쿼리)
- [7. MCP 응답과의 대응](#7-mcp-응답과의-대응)
- [8. 개발 메모](#8-개발-메모)
- [부록: 전체 스키마 (SDL)](#부록-전체-스키마-sdl)

## 1. 개요

| 항목 | 값 |
|---|---|
| 엔드포인트 | `POST /api/graphql` (GET도 지원) |
| GraphQL IDE | <http://127.0.0.1:8000/api/graphiql> (GraphiQL — 스키마 탐색, 자동완성, 쿼리 실행) |
| 루트 타입 | `Query`만 있음. Mutation·Subscription 없음 |
| 인증 | Google 로그인 세션 쿠키. `X-Portfolio-View` 헤더로 개인(`personal`) 또는 가족 통합(`combined`) 선택 |
| CORS | 설정하지 않음 — 같은 출처(서버가 제공하는 대시보드)나 Vite 개발 서버 프록시에서만 브라우저 호출 가능 |
| 구현 | async-graphql 7 + async-graphql-rocket ([server/src/graphql.rs](../server/src/graphql.rs)) |

- 현황과 비중 계산은 MCP의 `get_portfolio_summary`, `compare_sector_etf`와 같은 코드를 사용합니다([7장](#7-mcp-응답과의-대응)).
- 원장은 요청마다 읽습니다. 서버는 외부 공개 명부와 시총·ETF 자료만 일시 보관합니다. [출처와 보관 기간](../server/README.md#섹터-비교-자료)
- Google 로그인 세션 쿠키가 필요합니다. 관리자와 구성원 모두 기본값은 `personal`입니다. `X-Portfolio-View: combined`로 본인을 포함한 가족의 계좌와 잔고를 조회합니다. 그 밖의 값은 `400`을 반환합니다.
- `strategy`, `sectorChanges`, 분류·목표·메모·경고에는 항상 로그인한 사용자의 설정을 적용합니다. 다른 구성원의 관심 종목과 분류는 가져오지 않습니다. 주식의 미배정 기여율은 분모에 남습니다. 내 자산군에 대응하는 코드가 없는 종목은 `:unassigned`로 표시합니다.
- 가족의 같은 정규 티커는 합산합니다. 티커가 없는 주식은 구성원 및 원본 ID로 구분하고, 현금 등은 자산군과 이름을 대조합니다.
- 가족 잔고의 `fxRate`는 해당 원장에서 가져오므로 로그인한 사용자의 `fxRates`와 다를 수 있습니다. 타인의 계좌·잔고와 내 분류가 아직 없는 가족 종목은 음수 ID를 사용합니다. 해당 가족 종목을 분류할 때는 [자산배분 API](../server/README.md#52-라우트)에 같은 조회 헤더를 보냅니다.

## 2. 요청 방법

이 예시의 `cookies.txt`는 브라우저 로그인 세션이 담긴 로컬 쿠키 파일입니다.

### POST (권장)

```bash
curl -s -X POST http://127.0.0.1:8000/api/graphql \
  -b cookies.txt -H 'X-Portfolio-View: combined' \
  -H 'Content-Type: application/json' \
  -d '{"query":"query($n: Int!) { summary { totalValue } sectorChanges(limit: $n) { stockName reason } }","variables":{"n":5}}'
```

- 본문: `{"query": "...", "variables": {...}, "operationName": "..."}` (`variables`, `operationName`은 선택)
- **`Content-Type: application/json` 헤더가 필수입니다.** 없으면 라우트가 매칭되지 않아 `404`를 응답합니다.
- 배치 요청(JSON 배열)은 지원하지 않습니다(`400`). 여러 데이터가 필요하면 한 쿼리에 필드를 함께 적으세요.

### GET

```bash
curl -s -G -b cookies.txt http://127.0.0.1:8000/api/graphql \
  --data-urlencode 'query=query($n: Int!) { sectorChanges(limit: $n) { id } }' \
  --data-urlencode 'variables={"n":5}'
```

쿼리 파라미터는 `query`, `variables`(JSON 문자열), `operationName`입니다.

### 응답

성공하면 `data`에 결과가 들어갑니다.

```json
{"data":{"holdings":[{"name":"Nintendo","valueKrw":2110881.0,"weight":2.82,"weightInEquity":3.26,"sector":"IP / Content"}]}}
```

오류가 나면 HTTP 상태는 `200`이고 `errors` 배열이 들어갑니다.

| 상황 | 예 |
|---|---|
| 없는 필드 | `{"data":null,"errors":[{"message":"Unknown field \"nope\" on type \"Summary\".","locations":[{"line":1,"column":13}]}]}` |
| 인자 검증 실패 | `{"data":null,"errors":[{"message":"Failed to parse \"Int\": the value is 0, must be greater than or equal to 1","locations":[{"line":1,"column":24}],"path":["sectorChanges"]}]}` |
| mutation 요청 | `{"data":null,"errors":[{"message":"Schema is not configured for mutations.", ...}]}` |
| DB 오류 | `message`에 원인 체인 전체가 들어가고, 서버 로그(stderr)에 `[graphql] 오류: ...`가 남음 |

## 3. Query 레퍼런스

| Query | 인자 | 반환 | 대응 MCP 도구 |
|---|---|---|---|
| `summary` | — | `Summary!` | `get_portfolio_summary`, 가족 합산 항목은 `get_family_portfolio_summary` |
| `stocks` | `assetClass`, `sector`, `query` (`String`), `held`, `hasTarget` (`Boolean`) (모두 선택) | `[StockView!]!` | `list_stocks` |
| `holdings` | `stockId: Int`, `assetClass`, `sector`, `owner`, `query` (`String`), `accountId: Int`, `accountType: AccountType` (모두 선택) | `[HoldingView!]!` | `list_holdings` |
| `accounts` | — | `[AccountView!]!` | `list_accounts` |
| `strategy` | — | `Strategy!` | `get_strategy` |
| `sectorChanges` | `stockId: Int`, `limit: Int! = 50` | `[SectorChange!]!` | `get_sector_change_history` |
| `sectorMarketCaps` | `sectorId: Int!` | `SectorMarketCaps!` | — |
| `etfBenchmarks` | `query: String!` | `EtfSearch!` | `list_etf_benchmarks` |
| `etfListings` | `symbols: [String!]!` | `[ListedEtf!]!` | — |
| `sectorEtf` | `sectorId: Int!`, `symbol: String!` | `SectorEtf!` | `compare_sector_etf` |

### summary

현재 포트폴리오 상태 전체입니다: 총 평가액, 보유·모니터링 종목 수(`holdingCount`, `stockCount`, `unheldStockCount`), 자산군·섹터별 현재 vs 목표(목표 금액, 차액, 상태), 섹터 그룹 합산 점검,
소유자별·계좌별 합계, 보조 노출·전략 태그 집계, 상위 10개 보유 종목(계좌 합산), 경고. 필드 설명은 [4장](#4-주요-타입)을 보세요.

### stocks

모니터링·목표 관리 종목(1종목 1행, 모든 계좌 보유분 합산 + 미보유 관심/목표 종목 포함)을 합산 평가액 내림차순(미보유는 목표 비중 내림차순)으로 돌려줍니다.

| 인자 | 일치 방식 |
|---|---|
| `assetClass` | 자산군 코드 정확히 일치 (`equity`, `cash`, `gold`, `bond` 등, 대소문자 무시) |
| `sector` | 이 섹터에 비중을 배정한 종목만 (이름 정확히 일치, 대소문자 무시) |
| `held` | 보유 여부 (`true` = 보유 중만, `false` = 미보유 모니터링만) |
| `hasTarget` | 종목 목표 비중(`targetWeight`) 설정 여부 |
| `query` | 종목명·티커·메모·태그에 부분 일치 (대소문자 무시) |

### holdings

실제 보유 잔고를 원화 평가액 내림차순으로 돌려줍니다. **계좌별 한 행**입니다(같은 종목을 두 계좌에 보유하면 두 행).

| 인자 | 일치 방식 |
|---|---|
| `stockId` | 소속 종목 id (`stocks.id`) 일치 |
| `assetClass` | 자산군 코드 정확히 일치 (`equity`, `cash`, `gold`, `bond` 등, 대소문자 무시) |
| `sector` | 이 섹터에 비중을 배정한 종목의 보유 행만 (이름 정확히 일치, 대소문자 무시). 평가액은 각 행의 전체 금액 |
| `owner` | 소유자 정확히 일치 |
| `accountId` | 이 계좌의 종목만 |
| `accountType` | 계좌 종류가 일치하는 종목만 (`AccountType` enum) |
| `query` | 종목명·티커·메모에 부분 일치 (대소문자 무시) |

빈 문자열은 필터를 적용하지 않은 것과 같습니다. 여러 인자를 주면 모두 만족하는 종목만 돌려줍니다.
`weight`는 필터와 무관하게 **조회 범위 전체 대비** 비중입니다.

### accounts

등록된 증권 계좌를 원화 평가액 내림차순으로 돌려줍니다(종목이 없는 계좌 포함). 계좌가 지정되지 않은 종목 금액은
`summary.unassignedAccountValue`에 있습니다. 필드는 [AccountView](#accountview)를 보세요.

### strategy

목표 설정입니다: 자산군 목표(`assetClasses`), 섹터 목표(`sectors`), 섹터 그룹(`sectorGroups`), 각 목표 합계, 환율, 설정(`settings` — 한도 규칙, 전략 메모 `notes`).
현재 금액은 들어 있지 않습니다. 현재 vs 목표 비교는 `summary`를 쓰세요.

각 섹터의 `strategy.sectors[].benchmarkEtfs`는 설정에서 저장한 비교 탭 순서입니다. 기본값은 빈 배열입니다.

### sectorChanges

종목의 섹터 비중 변경 이력을 최신순으로 반환합니다. `fromSectorAllocations`와 `toSectorAllocations`에 변경 전후 섹터 이름과 비중을 반환합니다. `limit`은 1~500이며 범위를 벗어나면 검증 오류입니다. 종목을 삭제해도 이력은 남습니다.

### sectorMarketCaps

보유 종목에 각 계좌의 원화 환산액과 섹터 기여율을 적용해 섹터 배정액을 구합니다. 배정액이 양수이고 시가총액을 확인한 기업끼리 비교합니다. 관심종목, 종목코드가 없는 종목, 확인한 ETF와 시총 미제공 종목은 제외합니다. 같은 상장 종목의 코드 표기가 다른 경우(예를 들어 `005930`과 `005930.KS`)에는 배정액을 합산하고 기업 시총은 한 번만 셉니다.

| 응답 | 계산 |
|---|---|
| `coverage` | 비교에 포함한 배정액 합계 ÷ 전체 섹터 평가액 × 100 |
| `fullCoverage` | 비교에 포함한 종목의 전체 보유액 합계 ÷ 이 섹터에 속한 모든 종목의 전체 보유액 합계 × 100 |
| `incomplete` | 외부 시세 또는 관련 ETF 명부를 불러오는 데 실패한 경우 true |
| `rows[].stockIds`, `marketCapKrw`, `asOf` | 원장의 종목 ID 목록, 원화 시가총액, 시장 현지 거래일 |
| `marketCapWeight` | 기업 시총 ÷ 비교 대상 기업의 시총 합계 × 100 |
| `holding.fullValueKrw`, `holding.allocatedValueKrw` | 모든 계좌의 원화 보유액 합계, 섹터 기여율을 적용한 배정액 |
| `holding.allocationPct` | 배정액 ÷ 전체 보유액 × 100. 같은 상장 종목의 표기가 다르면 각 종목의 기여율을 적용한 뒤 합산한 금액으로 계산 |
| `holding.fullWeight` | 배정 전 비중. 기업의 전체 보유액 ÷ 비교 대상 기업의 전체 보유액 합계 × 100 |
| `holdingWeight` | 배정 후 비중. 기업의 섹터 배정액 ÷ 비교 대상 기업의 배정액 합계 × 100 |
| `diffPp`, `multiple` | 배정 후 비중 − 시총 비중(%p), 배정 후 비중 ÷ 시총 비중(배) |
| `fullDiffPp`, `fullMultiple` | 배정 전 비중 − 시총 비중(%p), 배정 전 비중 ÷ 시총 비중(배) |

비중은 원 단위로 반올림하기 전의 금액으로 계산합니다. 서버는 행을 `diffPp` 내림차순으로 반환하며 웹에서 선택한 표시 기준과 정렬 방식에 맞춰 다시 정렬합니다. 시총을 확인한 기업이 한 곳뿐이면 시총과 선택한 기준의 보유 금액을 표시합니다.

### etfBenchmarks / etfListings

`etfBenchmarks`는 검색어(1~100자)로 국내·미국 상장 ETF의 코드·상품명·제공된 투자 목적을 검색합니다. `benchmarks`에는 최대 30개, `unavailable`에는 조회 실패한 시장이 들어갑니다. `etfListings`는 종목코드 배열로 명부에서 찾은 상품만 입력 순으로 반환합니다. 대소문자는 구분하지 않고 중복은 한 번만 표시합니다.

### sectorEtf

해당 섹터에 등록된 ETF 한 개의 공개 편입 비중 상위 10개를 반환합니다. `source`, `sourceUrl`은 자료 출처, `asOf`는 자료 기준일입니다. 기준일이 없으면 null입니다. ETF와 내 포트폴리오의 평가일이 다를 수 있습니다.

- 미국 Roundhill ETF는 네이버 증권에서 비중을 하나도 받지 못하면 [운용사 일별 CSV](APIS.md#nasdaq-trader와-운용사-보유내역)를 조회합니다. 이 경우 `source`는 `Roundhill`, `sourceUrl`은 운용사 상품 페이지, `asOf`는 사용한 파일의 기준일입니다.
- `holding`은 [시총 비교](#sectormarketcaps)와 같은 필드를 사용합니다. ETF 비교에서는 이 섹터에 속한 모든 종목을 대상으로 전체 보유액 합계 대비 배정 전 비중(`holding.fullWeight`)과 배정액 합계 대비 배정 후 비중(`currentSectorWeight`)을 계산합니다. 전체 보유액이 0인 종목은 `holding.allocationPct`가 null입니다. 식별할 수 없는 ETF 구성종목은 `holding`이 null입니다.
- `etfWeight`는 ETF 전체에서 차지하는 비중입니다. 보유 비중과 ETF 비중 모두 상위 10개 합계로 다시 나누지 않습니다. `currentDiffPp`는 배정 후 비중에서, `fullDiffPp`는 배정 전 비중에서 ETF 비중을 뺀 값입니다.
- `providerName`은 ETF가 제공한 원문입니다. `name`은 매칭된 원장의 표기를 우선합니다. `unresolvedIds`는 신규 등록 전 확인할 내 원장의 미확인 보유 주식입니다. 비슷한 이름으로 보유 비중을 합산하지 않습니다.
- `matchStatus`는 `matched`(섹터 내 보유 또는 관심), `etf_only`(해당 섹터에 없음), `unresolved`(식별 불가)입니다. 등록된 다른 종목의 ID는 `trackedStockId`에 표시합니다. 섹터 평가액이 없거나 종목을 식별할 수 없으면 현재 비중과 차이가 null입니다.
- `matchStatus`가 `etf_only`이고 `trackedStockId`가 없을 때 편집 권한이 있으면 [관심종목 추가 API](../server/README.md#52-라우트)를 사용할 수 있습니다. ETF 티커가 유효하고 원장에 이름만 같은 무티커 종목이 있으면 등록할 수 있으며, 해당 보유 비중과 차이는 티커가 확인될 때까지 null입니다.

## 4. 주요 타입

모든 타입과 필드는 [부록 SDL](#부록-전체-스키마-sdl)에 있습니다. 여기서는 의미 해석이 필요한 타입만 정리합니다.

### Summary

| 필드 | 설명 |
|---|---|
| `settings` | `Settings` — 제목, 평가 기준일, 전략 개정일, 한도 규칙, 전략 메모 |
| `fxRates` | `[FxRate]` — 통화별 1 단위당 KRW. KRW가 맨 앞 |
| `totalValue`, `equityValue` | 조회 범위 전체 / 주식 위험자산 원화 평가액 |
| `holdingCount`, `stockCount`, `unheldStockCount` | 계좌별 보유 행 수, 전체 모니터링 종목 수, 미보유 모니터링 종목 수 |
| `assetClasses` | `[AssetClassView]` — 자산군별 현재 vs 목표 |
| `assetClassTargetSum`, `sectorTargetSum` | 목표 합계 (100이 아니면 `CONFIG` 경고) |
| `sectors` | `[SectorView]` — 섹터별 현재 vs 목표 |
| `unclassifiedEquityValue` | 주식 위험자산 중 섹터에 배정되지 않은 평가액 합계 |
| `sectorCoverage` | 주식 평가액 중 내 섹터에 배정된 비율(%). 주식 평가액이 없으면 `null` |
| `unclassifiedValue`, `unclassifiedStockCount` | 미분류 자산과 주식 미배정분을 합친 금액, 해당 보유 종목 수 |
| `sectorGroups` | `[SectorGroupView]` — 섹터 합산 점검 |
| `owners` | `[OwnerView]` — 소유자별 금액·비중 (금액 내림차순) |
| `accounts` | `[AccountView]` — 계좌별 금액·비중 (금액 내림차순). `accounts` Query와 같음 |
| `unassignedAccountValue` | 계좌가 지정되지 않은 종목 금액 |
| `exposures`, `strategyTags` | `[TagView]` — 태그별 금액·비중·종목. 한 종목이 여러 태그에 들어가므로 합계가 100%가 아님 |
| `topHoldings` | `[TopHolding]` — 계좌별 보유분을 합산한 상위 10개 종목. `id`는 종목 ID, `holdingIds`는 합친 보유 행 ID 목록, `sectorAllocations`는 종목 내 섹터 비중 |
| `alerts` | `[Alert]` — `CRITICAL` → `WARNING` → `INFO` 순 |

### AssetClassView / SectorView

| 필드 | AssetClassView | SectorView |
|---|---|---|
| `currentValue` | 현재 금액 | 종목별 평가액 × 해당 섹터 기여율의 합 |
| `currentWeight` / `weightInEquity` | 조회 범위 전체 대비 비중 | 위험자산 내 비중 |
| `weightInTotal` | — | 조회 범위 전체 대비 비중 |
| `targetWeight` | 조회 범위 전체 대비 목표 | **위험자산 내** 목표 |
| `targetWeightInTotal` | — | 조회 범위 전체 기준 목표 = 위험자산 목표 × 섹터 목표 |
| `targetValue` | 조회 범위 전체 × 목표 | 조회 범위 전체 × 위험자산 목표 × 섹터 목표 |
| `gapValue` | 목표 금액 − 현재 금액 (**양수 = 부족**, 음수 = 초과) | 같음 |
| `diffPp` | 현재 − 목표 (%p) | 위험자산 내 현재 − 목표 (%p) |
| `maxWeight` | — | 위험자산 내 점검 상한 (`null`이면 없음) |
| `tolerancePp` | 적용된 허용 범위 (항목 값 또는 기본값) | 같음 |
| `status` | `Status` | `Status` |
| `holdings` | — | 섹터의 보유 종목 이름 (여러 계좌에 있어도 한 번만) |
| `positions` | — | `stockId`, 섹터 배정액 `valueKrw`, 배정액 기준 비중 `weight`, 전체 보유액 기준 비중 `fullWeight`. 분모가 없으면 비중은 null이며 미보유 종목은 제외 |
| `fullHoldings` | — | 기여율 적용 전 전체 보유액 기준의 `currentValue`, `weightInEquity`, `weightInTotal`, `diffPp`, `status`. 섹터 상세에서만 사용하며 경고와 섹터 그룹 집계는 배정액 기준 유지 |

섹터의 목표 금액은 **선택한 범위의 전체 평가액**을 기준으로 계산합니다. 섹터 목표 합계가 100%이면 섹터 `targetValue`의 합은 `totalValue × 위험자산 목표`가 됩니다.

### SectorGroupView

`weightInEquity`는 구성 섹터의 위험자산 내 비중 합입니다. `targetWeight`·`maxWeight`는 없을 수 있고,
`status`는 상한 초과(`OVER_MAX`)를 먼저 보고 그다음 목표 ± `settings.rebalanceBandPp`로 판정합니다.

### StockView

모니터링·목표 관리 종목(1종목 1행, 모든 계좌 합산 + 미보유 포함).

| 필드 | 설명 |
|---|---|
| `id`, `name`, `symbol`, `note` | 종목 id(`stocks.id`)와 기본 정보 (`symbol`은 대문자) |
| `assetClass`, `assetClassName` | 자산군 코드와 이름 |
| `sectorAllocations`, `sector` | 종목 내 섹터별 `{ sector weight }` 목록, 호환 필드인 최대 비중 섹터 이름 |
| `held`, `holdingCount`, `holdingIds`, `accounts` | 보유 여부, 보유 행 수(0이면 미보유), 보유 행 id 목록, 보유 계좌 표시 이름 |
| `valueKrw`, `weight`, `weightInEquity` | 합산 원화 평가액(미보유면 0), 조회 범위 전체 비중, 위험자산 내 비중 |
| `targetWeight`, `targetValue`, `gapValue`, `diffPp`, `status` | 종목 목표 비중, 목표 금액, 부족액(양수=부족), 차이, 상태 |
| `exposures`, `strategyTags` | 보조 노출, 전략 태그 |
| `updatedAt` | 마지막 수정 시각 (UTC) |

### HoldingView

| 필드 | 설명 |
|---|---|
| `id`, `stockId`, `name`, `symbol`, `owner`, `note` | 보유 행 id, 소속 종목 id(`stocks.id`), 기본 정보 (`symbol`은 대문자) |
| `accountId`, `account`, `accountType` | 보유 계좌 id, 표시 이름(`미래에셋증권 ISA 123-45-678901`), 종류. 계좌 미지정이면 모두 `null` |
| `assetClass`, `assetClassName` | 자산군 코드와 이름 |
| `sectorAllocations`, `sector` | 소속 종목의 섹터 비중 목록과 최대 비중 섹터 이름. 배정이 없으면 각각 `[]`, `null` |
| `currency`, `quantity`, `price`, `marketValue` | 보유 통화 기준 값. `quantity`·`price`는 없을 수 있음 |
| `fxRate`, `valueKrw` | 적용 환율, 원화 평가액 (`marketValue × fxRate`, 원 단위 반올림) |
| `weight` | 조회 범위 전체 대비 비중 |
| `weightInEquity` | 위험자산 내 비중 — equity 종목만, 나머지는 `null` |
| `targetWeight`, `diffPp` | 이 행의 종목 목표 비중(조회 범위 전체 대비)과 차이 — 설정한 경우만. 경고는 같은 종목 행을 합산해 판단 ([MCP 문서](mcp.md#종목-합산-규칙)) |
| `exposures`, `strategyTags` | 보조 노출, 전략 태그 |
| `costBasis` | 매입단가 (보유 통화 기준) |
| `purchaseAmount` | 매입금액 (보유 통화 기준) |
| `unrealizedGain`, `unrealizedGainKrw` | 평가손익 (보유 통화 기준 / 원화 환산) |
| `returnRate` | 수익률 (%) |
| `updatedAt` | 마지막 수정 시각 (UTC) |

### AccountView

| 필드 | 설명 |
|---|---|
| `id` | 계좌 id |
| `portfolioOwner` | 가족 통합 조회에서 이 계좌를 보유한 사용자 이메일 |
| `company` | 증권회사 |
| `accountNumber` | 계좌번호 (입력한 형식 그대로) |
| `accountType`, `accountTypeName` | `AccountType` enum과 표시 이름 (아래 [값 규칙](#5-값-규칙)) |
| `updatedAt` | 마지막 수정 시각 (UTC) |
| `lastSyncedAt` | 마지막 보유종목 반영 시각 또는 웹에서 가져온 엑셀의 기준 시각 (RFC 3339, UTC). 기록이 없으면 `null` |
| `holdingCount` | 이 계좌의 종목 행 수 |
| `value`, `weight` | 원화 평가액, 조회 범위 전체 대비 비중 |

### Alert

| 필드 | 설명 |
|---|---|
| `level` | `CRITICAL`(한도·상한 초과) · `WARNING`(목표 이탈, 설정 오류) · `INFO`(목표 대비 부족) |
| `scope` | `ASSET_CLASS` · `SECTOR` · `SECTOR_GROUP` · `HOLDING` · `CONFIG` |
| `subject` | 대상 이름 (자산군·섹터·그룹·종목 이름, 또는 `자산군 목표`·`섹터 목표`·`미분류`) |
| `message` | 사람이 읽는 설명 (한국어) |

어떤 조건에서 어떤 경고가 생기는지는 [README의 경고 규칙](../README.md#경고-규칙)에 있습니다.

## 5. 값 규칙

| 항목 | 규칙 |
|---|---|
| 필드 이름 | camelCase |
| 원화 금액 | `Float`, **원 단위 반올림** (`totalValue`, `valueKrw`, `currentValue`, `targetValue`, `gapValue` 등) |
| 보유 통화 금액 | `marketValue`, `price` — 반올림하지 않은 원래 값 |
| 비중 | `Float`, % 단위. 일반 현황은 소수 둘째 자리로 반올림하며 `positions`와 시총·ETF 비교값은 계산 정밀도를 유지 |
| 차이 | 일반 현황의 `diffPp`(%p) = 현재 − 목표, `gapValue`(원) = 목표 − 현재 |
| id | `Int` |
| 날짜 | `String`, `YYYY-MM-DD` |
| 시각 | `String`, UTC `YYYY-MM-DD HH:MM:SS` |
| nullable | 값이 없거나 해당 없음 (예: 비주식 종목의 `sector`, `weightInEquity`) |

**`Status` enum**

| 값 | 의미 |
|---|---|
| `OK` | 목표 ± 허용 범위 안 (목표가 없으면 상한만 확인) |
| `OVER` | 현재 − 목표 > 허용 범위 |
| `UNDER` | 목표 − 현재 > 허용 범위 |
| `OVER_MAX` | 점검 상한(`maxWeight`) 초과 — 다른 판정보다 우선 |

**`AccountType` enum** (MCP·DB에서는 소문자 코드)

| 값 | MCP·DB 코드 | 이름 |
|---|---|---|
| `GENERAL` | `general` | 종합 |
| `ISA` | `isa` | ISA |
| `PENSION_SAVINGS` | `pension_savings` | 연금저축 |
| `CMA` | `cma` | CMA |
| `GOLD` | `gold` | 금거래 |

## 6. 예시 쿼리

### 대시보드 전체 (한 번에)

웹 대시보드가 실제로 쓰는 쿼리는 [web/src/api.ts](../web/src/api.ts)의 `DASHBOARD_QUERY`입니다. 구조만 줄이면:

```graphql
fragment Tag on TagView { tag value weight holdings }

query Dashboard($changeLimit: Int!) {
  summary {
    settings { title valuationDate strategyRevisedAt singleHoldingMaxWeight notes }
    fxRates { currency rate }
    totalValue
    assetClasses { code name currentWeight targetWeight gapValue status }
    sectors { name weightInEquity targetWeight maxWeight gapValue status holdings }
    sectorGroups { name weightInEquity targetWeight maxWeight status }
    exposures { ...Tag }
    strategyTags { ...Tag }
    owners { owner value weight }
    accounts { id company accountNumber accountTypeName value weight }
    unassignedAccountValue
    topHoldings { name weight holdingIds }
    alerts { level message }
  }
  stocks { id name symbol assetClass sectorAllocations { sector weight } held valueKrw weight targetWeight gapValue status }
  holdings { id stockId name symbol owner accountId account assetClassName sectorAllocations { sector weight } valueKrw weight }
  sectorChanges(limit: $changeLimit) { stockName fromSectorAllocations { sector weight } toSectorAllocations { sector weight } reason changedAt }
}
```

```json
{ "changeLimit": 20 }
```

### 섹터 비교

섹터 ID와 해당 섹터에 등록된 ETF 코드를 사용합니다. 웹에서는 외부 자료 한 곳의 장애가 다른 표에 영향을 주지 않도록 시총과 ETF 쿼리를 각각 호출합니다.

```graphql
query CompareSector($sectorId: Int!, $symbol: String!) {
  sectorMarketCaps(sectorId: $sectorId) {
    coverage fullCoverage incomplete
    rows {
      stockIds marketCapKrw asOf marketCapWeight holdingWeight diffPp multiple fullDiffPp fullMultiple
      holding { fullValueKrw allocatedValueKrw allocationPct fullWeight }
    }
  }
  sectorEtf(sectorId: $sectorId, symbol: $symbol) {
    symbol name source sourceUrl asOf
    rows {
      name providerName unresolvedIds symbol etfWeight currentSectorWeight currentDiffPp fullDiffPp matchStatus held trackedStockId
      holding { fullValueKrw allocatedValueKrw allocationPct fullWeight }
    }
  }
}
```

```graphql
{
  etfBenchmarks(query: "반도체") { benchmarks { symbol name market objective } unavailable }
  etfListings(symbols: ["091160", "SOXX"]) { symbol name }
}
```

### 목표 대비 부족한 섹터와 부족액

서버에 상태 필터가 없으므로 받아서 `status == UNDER` 또는 `gapValue > 0`으로 거릅니다.

```graphql
{
  summary {
    sectors { name weightInEquity targetWeight gapValue status }
  }
}
```

### 점검이 필요한 경고만

```graphql
{
  summary {
    alerts { level scope subject message }
  }
}
```

### 특정 소유자·섹터의 종목

```graphql
{
  holdings(owner: "배우자", assetClass: "equity") { name symbol valueKrw weight weightInEquity }
}
```

### 계좌별 종목

```graphql
{
  accounts { id company accountNumber accountTypeName holdingCount value weight }
  holdings(accountType: PENSION_SAVINGS) { name account valueKrw weight }
}
```

### 종목 하나의 변경 이력

```graphql
query History($id: Int!) {
  sectorChanges(stockId: $id, limit: 10) { fromSectorAllocations { sector weight } toSectorAllocations { sector weight } reason changedAt }
}
```

### 전략 원칙과 목표

```graphql
{
  strategy {
    settings { notes singleHoldingMaxWeight holdingBuyStopPp holdingRebalancePp rebalanceBandPp }
    assetClasses { code name targetWeight }
    sectors { id name targetWeight maxWeight description benchmarkEtfs }
    sectorGroups { name sectors targetWeight maxWeight }
    assetClassTargetSum
    sectorTargetSum
  }
}
```

## 7. MCP 응답과의 대응

개인 현황과 전략은 GraphQL과 MCP가 같은 구조체를 직렬화합니다. 가족 현황은 [`get_family_portfolio_summary`](mcp.md#get_family_portfolio_summary)가 합산 항목만 제공합니다. ETF 탐색용 MCP 도구는 미등록 후보도 비교할 수 있고 더 많은 행과 목표 비중을 제공합니다.

| 구분 | GraphQL | MCP (JSON) |
|---|---|---|
| 필드 이름 | `valueKrw`, `weightInEquity` | `value_krw`, `weight_in_equity` |
| 상태 | `OVER_MAX` | `over_max` |
| 계좌 종류 | `PENSION_SAVINGS` | `pension_savings` |
| 경고 레벨·범위 | `CRITICAL`, `SECTOR_GROUP` | `critical`, `sector_group` |
| 필드 선택 | 필요한 필드만 | 항상 전체 |
| 종목 필터 결과 | 배열만 | `count`, `total_value_krw`, `holdings` |
| `sectorChanges.limit` 범위 밖 | 검증 오류 | 1~500으로 잘라서 적용 |

## 8. 개발 메모

| 파일 | 역할 |
|---|---|
| [server/src/graphql.rs](../server/src/graphql.rs) | `Query` 루트, 스키마 생성(`build_schema`), SDL 출력(`sdl`) |
| [server/src/summary.rs](../server/src/summary.rs) | `Summary`, `HoldingView` 등 계산 결과 타입 (`SimpleObject`), `Status`·`AlertLevel`·`AlertScope` (`Enum`) |
| [server/src/model.rs](../server/src/model.rs) | `Settings`, `FxRate`, `Sector`, `Account` 등 도메인 타입 (`SimpleObject`), `AccountType` (`Enum`) |
| [server/src/research/](../server/src/research/) | ETF 명부·공개 보유내역, 시총과 섹터 비중 비교 |
| [server/src/ops.rs](../server/src/ops.rs) | `Strategy` 타입 |
| [server/src/web.rs](../server/src/web.rs) | `/api/graphql`(POST·GET), `/api/graphiql` 라우트 |
| [web/src/api.ts](../web/src/api.ts) | 대시보드 쿼리와 TypeScript 타입 |

- 구조체의 Rust 문서 주석(`///`)이 GraphQL 설명(description)이 됩니다. GraphiQL과 SDL에 그대로 보입니다.
- **필드를 추가하려면**: 해당 구조체에 필드를 추가하면 GraphQL(camelCase)과 MCP(snake_case) 응답에 함께 나타납니다.
  대시보드에서 쓰려면 `web/src/api.ts`의 쿼리와 타입도 고친 뒤 `npm run build`로 타입 검사를 통과시키세요.
- **스키마 문서 갱신**: 타입을 바꾼 뒤 아래 명령으로 SDL을 출력해 [부록](#부록-전체-스키마-sdl)을 교체합니다.

  ```bash
  cd server && cargo run -q -- schema
  ```

- 변경 작업은 REST API와 MCP가 담당하며 `ops.rs`의 입력 검증과 트랜잭션을 공유합니다.

## 부록: 전체 스키마 (SDL)

`cargo run -q -- schema` 출력입니다.

```graphql
"""
계좌 종류. DB·MCP에서는 snake_case 코드(general, isa, ...)를 쓴다.
"""
enum AccountType {
  """
  종합(위탁) 계좌
  """
  GENERAL
  """
  ISA (개인종합자산관리계좌)
  """
  ISA
  """
  연금저축
  """
  PENSION_SAVINGS
  """
  CMA
  """
  CMA
  """
  금거래 (KRX 금현물)
  """
  GOLD
}

"""
계좌별 평가액
"""
type AccountView {
  id: Int!
  """
  가족 통합 조회 시 이 계좌를 보유한 Google 계정
  """
  portfolioOwner: String
  """
  증권회사
  """
  company: String!
  """
  계좌번호
  """
  accountNumber: String!
  accountType: AccountType!
  """
  계좌 종류 표시 이름 (종합, ISA, 연금저축, CMA, 금거래)
  """
  accountTypeName: String!
  updatedAt: String!
  """
  마지막 보유종목 반영 시각 또는 웹에서 가져온 엑셀의 기준 시각 (UTC)
  """
  lastSyncedAt: String
  holdingCount: Int!
  value: Float!
  """
  조회 범위 전체 대비 비중(%)
  """
  weight: Float!
}

type Alert {
  level: AlertLevel!
  scope: AlertScope!
  subject: String!
  message: String!
}

enum AlertLevel {
  CRITICAL
  WARNING
  INFO
}

enum AlertScope {
  ASSET_CLASS
  SECTOR
  SECTOR_GROUP
  HOLDING
  CONFIG
}

"""
Level 1 자산군 목표
"""
type AssetClass {
  code: String!
  name: String!
  """
  조회 범위 전체 대비 목표(%)
  """
  targetWeight: Float!
  """
  허용 범위(%p). 없으면 settings.rebalance_band_pp
  """
  tolerancePp: Float
  sortOrder: Int!
}

"""
자산군별 현재 vs 목표
"""
type AssetClassView {
  code: String!
  name: String!
  currentValue: Float!
  currentWeight: Float!
  targetWeight: Float!
  targetValue: Float!
  """
  목표 금액 − 현재 금액 (양수면 부족)
  """
  gapValue: Float!
  diffPp: Float!
  tolerancePp: Float!
  status: Status!
}

type EtfRow {
  name: String!
  """
  ETF가 제공한 원문. 원장의 한글 표시명과 별도로 보존한다.
  """
  providerName: String
  """
  신규 추가 전에 검토할 내 원장의 무티커 보유 종목 ID. 이름만으로 비중을 합산하지 않는다.
  """
  unresolvedIds: [Int!]!
  symbol: String
  exchange: String
  etfWeight: Float
  """
  식별할 수 없는 ETF 구성종목은 null
  """
  holding: HoldingBreakdown
  """
  이 섹터의 전체 배정액 대비 배정 후 비중(%)
  """
  currentSectorWeight: Float
  """
  현재 섹터 내 보유 비중 − ETF 비중(%p)
  """
  currentDiffPp: Float
  """
  기여율 적용 전 비중 − ETF 비중(%p)
  """
  fullDiffPp: Float
  targetSectorWeight: Float
  """
  섹터 내 목표 비중 − ETF 비중(%p)
  """
  diffPp: Float
  matchStatus: String!
  id: Int
  held: Boolean
  """
  섹터 밖에서 이미 관리 중인 종목
  """
  trackedStockId: Int
}

type EtfSearch {
  benchmarks: [ListedEtf!]!
  """
  명부 갱신에 실패한 시장
  """
  unavailable: [String!]!
}

"""
통화별 환율 (1 단위당 KRW)
"""
type FxRate {
  currency: String!
  rate: Float!
  updatedAt: String!
}

"""
시총·ETF 비교에서 같은 종목의 섹터 배정 전후 평가액
"""
type HoldingBreakdown {
  fullValueKrw: Float!
  allocatedValueKrw: Float!
  """
  전체 보유액 중 이 섹터에 배정한 비율(%). 같은 상장 종목은 금액을 합산한 뒤 계산한다.
  """
  allocationPct: Float
  """
  비교 대상 종목의 전체 보유액 합계 대비 배정 전 비중(%)
  """
  fullWeight: Float
}

"""
보유 잔고(계좌별 한 행) + 환산 금액·비중
"""
type HoldingView {
  id: Int!
  """
  소속 종목 id (stocks.id)
  """
  stockId: Int!
  name: String!
  symbol: String
  owner: String!
  """
  보유 계좌 id. null = 계좌 미지정
  """
  accountId: Int
  """
  계좌 표시 이름 (증권회사 종류 계좌번호)
  """
  account: String
  accountType: AccountType
  assetClass: String!
  assetClassName: String!
  """
  가장 큰 비중을 가진 섹터 (기존 API 호환)
  """
  sector: String
  sectorAllocations: [SectorAllocation!]!
  currency: String!
  quantity: Float
  price: Float
  """
  보유 통화 기준 평가액
  """
  marketValue: Float!
  fxRate: Float!
  valueKrw: Float!
  """
  조회 범위 전체 대비 비중(%)
  """
  weight: Float!
  """
  주식 위험자산 내 비중(%) — equity 자산군만
  """
  weightInEquity: Float
  """
  소속 종목의 목표 비중 (조회 범위 전체 대비 %)
  """
  targetWeight: Float
  """
  소속 종목 합산 비중 − 종목 목표 비중 (%p)
  """
  diffPp: Float
  exposures: [String!]!
  strategyTags: [String!]!
  note: String
  """
  매입단가 (보유 통화 기준)
  """
  costBasis: Float
  """
  매입금액 (보유 통화 기준)
  """
  purchaseAmount: Float
  """
  평가손익 (보유 통화 기준)
  """
  unrealizedGain: Float
  """
  평가손익 (원화 환산)
  """
  unrealizedGainKrw: Float
  """
  수익률 (%)
  """
  returnRate: Float
  updatedAt: String!
}

type ListedEtf {
  symbol: String!
  name: String!
  market: String!
  objective: String
}

type MarketCapRow {
  """
  같은 상장 종목의 거래소 접미사 유무가 다른 경우 한 행으로 합산한다.
  """
  stockIds: [Int!]!
  marketCapKrw: Float!
  asOf: String!
  marketCapWeight: Float!
  holding: HoldingBreakdown!
  """
  비교 가능한 종목에 배정한 금액 합계 대비 비중(%)
  """
  holdingWeight: Float!
  """
  섹터 배정 후 비중 − 시총 비중(%p)
  """
  diffPp: Float!
  """
  섹터 배정 후 비중 ÷ 시총 비중
  """
  multiple: Float!
  """
  기여율 적용 전 비중 − 시총 비중(%p)
  """
  fullDiffPp: Float!
  """
  기여율 적용 전 비중 ÷ 시총 비중
  """
  fullMultiple: Float!
}

type OwnerView {
  owner: String!
  value: Float!
  weight: Float!
}

type Query {
  """
  등록한 벤치마크의 공시 비중 상위 10개와 해당 섹터의 실제 보유 비중을 비교한다.
  """
  sectorEtf(sectorId: Int!, symbol: String!): SectorEtf!
  """
  해당 섹터의 보유 기업 중 원화 시가총액을 확인한 종목끼리 비중을 비교한다.
  """
  sectorMarketCaps(sectorId: Int!): SectorMarketCaps!
  """
  국내·미국 상장 ETF를 티커·상품명·투자 목적으로 검색한다 (최대 30개).
  """
  etfBenchmarks(query: String!): EtfSearch!
  """
  설정과 비교 탭에 표시할 ETF 상품명을 종목코드 목록으로 한 번에 조회한다.
  """
  etfListings(symbols: [String!]!): [ListedEtf!]!
  """
  포트폴리오 현황 요약: 총 평가액, 자산군·섹터별 현재 vs 목표, 섹터 그룹 점검, 소유자별, 계좌별, 보조 노출, 상위 종목, 경고
  """
  summary: Summary!
  """
  종목 목록 (1종목 1행, 모든 계좌 보유분 합산 + 미보유 모니터링 종목 포함). 모든 필터는 선택이며 대소문자를 구분하지 않는다.
  """
  stocks(
    """
    자산군 code (equity, cash, gold, bond 등)
    """
    assetClass: String,
    """
    기여 비중이 있는 섹터 이름
    """
    sector: String,
    """
    보유 여부 필터 (true=보유 중만, false=미보유 모니터링만)
    """
    held: Boolean,
    """
    종목 목표 비중 설정 여부 필터
    """
    hasTarget: Boolean,
    """
    종목명·티커·메모·태그 부분 일치
    """
    query: String
  ): [StockView!]!
  """
  보유 잔고 (계좌별 한 행, 평가액 내림차순). 모든 필터는 선택이며 대소문자를 구분하지 않는다.
  """
  holdings(
    """
    종목 id (stocks.id)
    """
    stockId: Int,
    """
    자산군 code (equity, cash, gold, bond 등)
    """
    assetClass: String,
    """
    기여 비중이 있는 섹터 이름
    """
    sector: String,
    """
    소유자
    """
    owner: String,
    """
    계좌 id
    """
    accountId: Int,
    """
    계좌 종류
    """
    accountType: AccountType,
    """
    종목명·티커·메모 부분 일치
    """
    query: String
  ): [HoldingView!]!
  """
  증권 계좌 (평가액 내림차순, 종목이 없는 계좌 포함). 계좌 미지정 금액은 summary.unassignedAccountValue
  """
  accounts: [AccountView!]!
  """
  목표 설정: 자산군·섹터·섹터 그룹 목표, 환율, 한도 규칙, 전략 원칙 메모
  """
  strategy: Strategy!
  """
  종목의 섹터 비중 변경 이력 (최신순)
  """
  sectorChanges(stockId: Int, limit: Int! = 50): [SectorChange!]!
}

"""
Level 2 섹터 목표
"""
type Sector {
  id: Int!
  name: String!
  description: String!
  """
  비교 탭 순서대로 나열한 상장 ETF 코드
  """
  benchmarkEtfs: [String!]!
  """
  위험자산 내 목표(%)
  """
  targetWeight: Float!
  """
  위험자산 내 점검 상한(%)
  """
  maxWeight: Float
  tolerancePp: Float
  sortOrder: Int!
}

"""
종목 평가액과 전체 기준 목표 비중에서 섹터에 배정하는 몫
"""
type SectorAllocation {
  sector: String!
  """
  종목 내 기여 비중 (%)
  """
  weight: Float!
}

"""
종목 섹터 비중 변경 이력
"""
type SectorChange {
  id: Int!
  stockId: Int!
  stockName: String!
  fromSector: String
  toSector: String
  fromSectorAllocations: [SectorAllocation!]!
  toSectorAllocations: [SectorAllocation!]!
  reason: String!
  """
  UTC (YYYY-MM-DD HH:MM:SS)
  """
  changedAt: String!
}

type SectorEtf {
  symbol: String!
  name: String!
  source: String!
  sourceUrl: String!
  asOf: String
  rows: [EtfRow!]!
}

"""
섹터 합산 점검 그룹
"""
type SectorGroup {
  id: Int!
  name: String!
  description: String!
  targetWeight: Float
  maxWeight: Float
  """
  구성 섹터 이름
  """
  sectors: [String!]!
}

"""
섹터 그룹 합산 점검
"""
type SectorGroupView {
  id: Int!
  name: String!
  description: String!
  sectors: [String!]!
  currentValue: Float!
  weightInEquity: Float!
  targetWeight: Float
  maxWeight: Float
  status: Status!
}

type SectorMarketCaps {
  """
  시총을 확인한 종목들이 섹터 평가액에서 차지하는 비중(%)
  """
  coverage: Float!
  """
  시총을 확인한 종목들이 이 섹터 종목의 전체 보유액에서 차지하는 비중(%)
  """
  fullCoverage: Float!
  rows: [MarketCapRow!]!
  incomplete: Boolean!
}

"""
계좌별 평가액을 합산한 뒤 섹터 기여 비율만큼 배정한 보유분
"""
type SectorPosition {
  stockId: Int!
  valueKrw: Float!
  """
  섹터 평가액 대비 보유 비중(%). 평가액이 없으면 null
  """
  weight: Float
  """
  이 섹터에 속한 종목의 전체 보유액 합계 대비 기여율 적용 전 비중(%)
  """
  fullWeight: Float
}

"""
섹터 상세에서 종목별 기여율을 적용하지 않았을 때의 평가액과 목표 대비 상태
"""
type SectorValuation {
  currentValue: Float!
  weightInEquity: Float!
  weightInTotal: Float!
  diffPp: Float!
  status: Status!
}

"""
섹터별 현재 vs 목표 (위험자산 내부)
"""
type SectorView {
  id: Int!
  name: String!
  description: String!
  currentValue: Float!
  weightInEquity: Float!
  weightInTotal: Float!
  """
  위험자산 내 목표(%)
  """
  targetWeight: Float!
  """
  조회 범위 전체 기준 목표(%) = 위험자산 목표 × 섹터 목표
  """
  targetWeightInTotal: Float!
  targetValue: Float!
  gapValue: Float!
  diffPp: Float!
  maxWeight: Float
  tolerancePp: Float!
  status: Status!
  """
  이 섹터에서 현재 보유 중인 종목 이름
  """
  holdings: [String!]!
  """
  섹터 배정액 내림차순, 미보유 관심종목 제외
  """
  positions: [SectorPosition!]!
  """
  기여율을 적용하지 않은 상세 화면용 수치. 포트폴리오 합계와 경고에는 반영하지 않는다.
  """
  fullHoldings: SectorValuation!
}

"""
포트폴리오 설정과 한도 규칙
"""
type Settings {
  title: String!
  baseCurrency: String!
  """
  평가 기준일 (YYYY-MM-DD)
  """
  valuationDate: String
  """
  자산배분 전략 개정일 (YYYY-MM-DD)
  """
  strategyRevisedAt: String
  """
  조회 범위 전체 대비 단일 종목 비중 상한(%)
  """
  singleHoldingMaxWeight: Float!
  """
  종목 목표 대비 초과 시 신규 매수 중단 검토(%p)
  """
  holdingBuyStopPp: Float!
  """
  종목 목표 대비 초과 시 리밸런싱 검토(%p)
  """
  holdingRebalancePp: Float!
  """
  자산군·섹터 기본 허용 범위(%p)
  """
  rebalanceBandPp: Float!
  """
  전략 원칙·점검 규칙 (markdown)
  """
  notes: String!
  updatedAt: String!
}

"""
목표 대비 상태
"""
enum Status {
  """
  허용 범위 안
  """
  OK
  """
  목표 + 허용 범위 초과
  """
  OVER
  """
  목표 − 허용 범위 미달
  """
  UNDER
  """
  점검 상한 초과
  """
  OVER_MAX
}

"""
종목(모니터링 · 분류 · 목표 관리, 1종목 1행). 모든 계좌의 보유분을 합산하며 미보유 종목도 포함한다.
"""
type StockView {
  id: Int!
  name: String!
  symbol: String
  assetClass: String!
  assetClassName: String!
  """
  가장 큰 비중을 가진 섹터 (기존 API 호환)
  """
  sector: String
  sectorAllocations: [SectorAllocation!]!
  """
  보유 여부 (연결된 보유 행이 1건 이상이고 평가액/수량이 0보다 큼)
  """
  held: Boolean!
  """
  연결된 계좌별 보유 행 수 (0이면 미보유 모니터링 종목)
  """
  holdingCount: Int!
  """
  연결된 보유 행 id 목록 (평가액 내림차순)
  """
  holdingIds: [Int!]!
  """
  보유 계좌 표시 이름 목록 (중복 제거)
  """
  accounts: [String!]!
  """
  합산 원화 평가액 (미보유면 0)
  """
  valueKrw: Float!
  """
  조회 범위 전체 대비 현재 비중(%)
  """
  weight: Float!
  """
  주식 위험자산 내 비중(%) — equity 자산군만
  """
  weightInEquity: Float
  """
  Level 3 종목 목표 비중 (조회 범위 전체 대비 %)
  """
  targetWeight: Float
  """
  종목 목표 금액 (= 조회 범위 전체 × 종목 목표 비중)
  """
  targetValue: Float
  """
  목표 금액 − 현재 평가액 (양수면 부족/매수 여력, 음수면 초과)
  """
  gapValue: Float
  """
  현재 비중 − 종목 목표 비중 (%p)
  """
  diffPp: Float
  status: Status!
  exposures: [String!]!
  strategyTags: [String!]!
  note: String
  updatedAt: String!
}

"""
목표 설정 전체
"""
type Strategy {
  settings: Settings!
  fxRates: [FxRate!]!
  assetClasses: [AssetClass!]!
  assetClassTargetSum: Float!
  sectors: [Sector!]!
  sectorTargetSum: Float!
  sectorGroups: [SectorGroup!]!
}

"""
포트폴리오 현황 요약
"""
type Summary {
  settings: Settings!
  fxRates: [FxRate!]!
  totalValue: Float!
  equityValue: Float!
  """
  계좌별 보유 행 수
  """
  holdingCount: Int!
  """
  전체 관리·모니터링 종목 수 (보유 + 미보유)
  """
  stockCount: Int!
  """
  미보유 모니터링 종목 수
  """
  unheldStockCount: Int!
  assetClasses: [AssetClassView!]!
  assetClassTargetSum: Float!
  sectors: [SectorView!]!
  sectorTargetSum: Float!
  """
  종목별로 섹터에 배정되지 않은 비중에 해당하는 주식 위험자산 금액
  """
  unclassifiedEquityValue: Float!
  """
  주식 평가액 중 내 섹터에 배정한 비율(%). 주식 평가액이 없으면 null
  """
  sectorCoverage: Float
  """
  미분류 자산과 주식의 미배정 기여분을 합한 금액
  """
  unclassifiedValue: Float!
  """
  자산군 또는 섹터 기여율을 추가로 지정할 수 있는 보유 종목 수
  """
  unclassifiedStockCount: Int!
  sectorGroups: [SectorGroupView!]!
  owners: [OwnerView!]!
  """
  등록된 계좌 전체 (평가액 내림차순, 종목이 없는 계좌 포함)
  """
  accounts: [AccountView!]!
  """
  계좌가 지정되지 않은 종목 금액
  """
  unassignedAccountValue: Float!
  exposures: [TagView!]!
  strategyTags: [TagView!]!
  topHoldings: [TopHolding!]!
  alerts: [Alert!]!
}

"""
보조 노출/전략 태그 집계. 같은 종목이 여러 태그에 중복 포함되므로 합계는 100%가 아니다.
holdings는 현재 보유 중인 종목명 목록이며, 여러 계좌에 나눠 보유한 종목도 한 번만 나온다.
"""
type TagView {
  tag: String!
  value: Float!
  weight: Float!
  holdings: [String!]!
}

"""
종목별 합산 (여러 계좌에 나눠 보유한 같은 종목을 합친 값)
"""
type TopHolding {
  """
  종목 id (stocks.id)
  """
  id: Int!
  """
  합산한 보유 행 id 전체 (평가액 내림차순)
  """
  holdingIds: [Int!]!
  name: String!
  """
  가장 큰 비중을 가진 섹터 (기존 API 호환)
  """
  sector: String
  sectorAllocations: [SectorAllocation!]!
  valueKrw: Float!
  weight: Float!
}

"""
Directs the executor to include this field or fragment only when the `if` argument is true.
"""
directive @include(if: Boolean!) on FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT
"""
Directs the executor to skip this field or fragment when the `if` argument is true.
"""
directive @skip(if: Boolean!) on FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT
schema {
  query: Query
}
```
