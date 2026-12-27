# stock-portfolio 웹 대시보드

포트폴리오의 현재 상태를 보여 주고 자산배분 설정을 편집하는 React 대시보드입니다.

- 원장 현황은 한 번에 읽고 섹터 비교 자료는 필요할 때 별도 GraphQL 쿼리로 받습니다 — [docs/graphql.md](../docs/graphql.md)
- 상단 메뉴에서 **내 포트폴리오**와 **가족 전체 포트폴리오**를 전환합니다. 가족은 본인 포함 2명 이상일 때 선택할 수 있습니다. 두 화면의 분류·목표·알림에는 로그인한 사람의 기준이 적용됩니다.
- **설정 → 투자철학**에서 Markdown 원칙, 개정일, 종목 한도와 점검 기준을 저장합니다. 가족 공유와 예시 가져오기도 이 탭에서 진행합니다.
- **계좌** 화면에서 증권회사별로 계좌를 조회하고 내 계좌를 추가하거나 삭제할 수 있습니다. **보유 종목** 화면에서 보유 잔고와 모니터링·목표 종목을 확인합니다.
- **섹터** 탭에서 상세 화면을 열어 보유 종목의 시총 대비 비중과 ETF 상위 10개 구성종목을 비교합니다.
- **설정 → 자산배분**에서 위험자산 종목별로 여러 섹터를 추가하고 기여 비중을 입력합니다. 100%에서 남은 비중은 미분류로 집계됩니다. 새 종목 등록과 선택 종목 일괄 지정에도 같은 입력을 사용합니다. 전략 설정과 엑셀 동기화는 [MCP 도구](../docs/mcp.md)로도 가능합니다.
- 빌드 결과(`dist/`)는 Rocket 서버가 `/`에서 제공합니다 — [server/README.md](../server/README.md)

- [1. 기술 스택](#1-기술-스택)
- [2. 실행과 빌드](#2-실행과-빌드)
- [3. 디렉터리 구조](#3-디렉터리-구조)
- [4. 데이터 흐름](#4-데이터-흐름)
- [5. 화면 구성](#5-화면-구성)
- [6. 차트 컴포넌트](#6-차트-컴포넌트)
- [7. 스타일과 색](#7-스타일과-색)
- [8. 숫자 표기](#8-숫자-표기)
- [9. 서버 스키마와 맞추기](#9-서버-스키마와-맞추기)
- [10. 점검](#10-점검)
- [11. 제한과 주의](#11-제한과-주의)

## 1. 기술 스택

| 영역 | 사용 | 비고 |
|---|---|---|
| UI | React 19.3 | 함수 컴포넌트 + hooks. `StrictMode` |
| 언어 | TypeScript 7.0 | **타입 검사만** 함(`tsc --noEmit`). 변환·번들은 Vite가 함 |
| 빌드·개발 서버 | Vite 8.3 + `@vitejs/plugin-react` 6.3 | |
| Node.js | **20.19 이상 또는 22.12 이상** | Vite 요구 사항. 개발 환경은 24 |

런타임 의존성은 `react`, `react-dom`뿐입니다. UI 라이브러리, 차트 라이브러리, 상태 관리, 라우터, GraphQL 클라이언트는 쓰지 않습니다.
차트는 HTML, SVG와 CSS로 직접 그리고, GraphQL은 `fetch`로 직접 호출합니다.

## 2. 실행과 빌드

모든 명령은 이 디렉터리(`web/`)에서 실행합니다.

```bash
npm install          # 처음 한 번

npm run dev          # 개발 서버 http://localhost:5173 (코드 수정 즉시 반영)
npm run build        # 타입 검사 → 빌드 → dist/
npm run preview      # 빌드 결과 미리보기 http://localhost:4173
```

| 명령 | 하는 일 | API 연결 |
|---|---|---|
| `npm run dev` | Vite 개발 서버. 저장하면 화면에 바로 반영(HMR) | `/api/*` → `http://127.0.0.1:8000` 프록시 ([vite.config.ts](vite.config.ts)) |
| `npm run build` | `tsc --noEmit`으로 타입 검사 후 `vite build` → `dist/index.html`, `dist/assets/index-[hash].js·css`. `package.json`의 버전을 `dist/version`에 기록 | — |
| `npm run preview` | `dist/`를 그대로 서빙 | dev와 같은 프록시 |

- dev·preview는 **Rocket 서버가 8000번에서 실행 중이어야** 데이터가 보입니다(`cd ../server && cargo run`).
  서버가 꺼져 있으면 화면에 `데이터를 불러오지 못했습니다: 502 Bad Gateway` 배너가 뜹니다.
- 프록시는 `/api`만 넘깁니다. `/mcp`는 넘기지 않습니다(대시보드는 MCP를 쓰지 않음).
- 타입 오류가 있으면 `npm run build`가 빌드 전에 멈추고 `dist/`는 바뀌지 않습니다.

**서버에 반영하기**: Rocket 서버는 `../web/dist`를 정적 파일로 제공합니다(서버 설정 `static_dir`).
`npm run build` 후 브라우저를 새로고침하면 바로 반영되며 서버를 다시 시작할 필요는 없습니다.
단, 서버를 시작할 때 `dist/index.html`이 없었다면 서버가 안내 페이지를 대신 띄우므로, 빌드 후 서버를 한 번 다시 시작하세요.

## 3. 디렉터리 구조

```
web/
  index.html              진입 HTML (lang="ko")
  vite.config.ts          React 플러그인, 개발 서버 /api 프록시
  tsconfig.json           strict, noUnusedLocals/Parameters, moduleResolution: bundler
  src/
    main.tsx              React 루트 마운트, styles.css 로드
    App.tsx               데이터 로딩·주기적 갱신·오류 처리, 화면 배치
    api.ts                GraphQL 쿼리(DASHBOARD_QUERY), 응답 TypeScript 타입, fetch 함수
    format.ts             원화·비중·%p·통화 표기, 축 눈금 계산
    styles.css            색 토큰(라이트/다크), 레이아웃, 차트·표 스타일
    sectors.css           섹터 목록과 상세, 도넛과 비교표 스타일
    components/
      Cards.tsx           카드 컴포넌트 (KPI, 자산군, 알림, 섹터, 상위 종목, 그룹, 태그, 메모, 이력)
      AccountMenu.tsx     가족 초대·해제·탈퇴·관리자 이전
      PhilosophyEditor.tsx 개인 투자철학·개정일·점검 기준
      StrategyTemplates.tsx 공유본과 예시 미리보기·복사
      FamilyClassifications.tsx 가족 전용 분류 정리
      AccountsPage.tsx    계좌 목록, 증권회사 필터, 추가 및 삭제
      HoldingsTable.tsx   보유 종목 표 (필터·정렬)
      HoldingsImport.tsx  설정의 엑셀 가져오기 및 환율 입력
      SettingsPage.tsx    설정 탭과 자산배분 편집
      BenchmarkEditor.tsx 섹터별 벤치마크 검색·등록·제거
      SectorsPage.tsx     섹터 목록과 상세, 보유·관심종목
      SectorHoldings.tsx  보유 비중 도넛, 보유 종목 표와 관심종목 목록
      SectorComparison.tsx 비교 요청과 비중 막대 공통 컴포넌트
      BenchmarkComparison.tsx 시가총액과 등록한 ETF별 보유 비중 비교 탭
      MarketCapComparison.tsx 시총 비중과 섹터 배정액 비중 비교
      EtfComparison.tsx   ETF 상위 구성종목 비교와 관심종목 추가
      Charts.tsx          차트 공통 컴포넌트 (분할 막대, 목표 미터, 순위 막대)
      Tooltip.tsx         툴팁 Provider와 hover·focus 훅
      StatusBadge.tsx     상태·경고 배지 (아이콘 + 라벨)
  dist/                   빌드 결과 (git 제외)
```

## 4. 데이터 흐름

1. [App.tsx](src/App.tsx)가 `/api/auth/session`에서 사용자와 가족 구성을 확인하고 `api.dashboard()`를 호출합니다. 조회 범위는 `X-Portfolio-View`로 전달합니다. 브라우저에 `stock.portfolio.view.<사용자 ID>`로 마지막 선택만 저장하며 처음에는 `personal`입니다.
2. [api.ts](src/api.ts)의 `DASHBOARD_QUERY` 하나로 `summary`, `stocks`, `sectorChanges(limit: 20)`, `strategy`를 함께 받습니다. `holdings`는 보유 종목 화면에서만 요청합니다.
   `POST /api/graphql`, `Content-Type: application/json`(서버가 이 헤더를 요구).
3. 받은 데이터를 상태(`data`)에 넣고 화면 전체를 그립니다. 계산(비중·목표 금액·상태·경고)은 모두 서버가 하고, 웹은 표시만 합니다.
4. 조회 화면에서는 **30초마다 다시 읽습니다**(`POLL_MS`). 브라우저 탭이 보이지 않거나 설정 화면을 열고 있을 때는 건너뜁니다.
   헤더의 '새로고침' 버튼으로 즉시 다시 읽을 수 있습니다.
5. 섹터 상세에서는 선택한 비교 탭에 따라 `sectorMarketCaps` 또는 `sectorEtf`를 조회합니다. 국내 ETF 상품명은 `etfListings`로 한 번에 조회합니다. 설정 검색은 입력이 250ms 동안 멈추면 `etfBenchmarks`를 호출합니다. 화면·비교 탭·검색어가 바뀌면 이전 조회를 취소합니다.

| 상황 | 화면 |
|---|---|
| 다시 읽는 중 | 이전 화면을 60% 투명도로 유지 (스켈레톤·레이아웃 이동 없음), 버튼에 `불러오는 중…` |
| 실패 (처음) | 오류 배너 + 서버 실행 확인 안내 |
| 실패 (이전 데이터 있음) | 오류 배너, 마지막으로 받은 데이터는 그대로 표시 |
| 종목 0개 | 엑셀 가져오기, 투자철학 작성과 전략 가져오기, 자산배분 설정 링크 |

`graphql()` 함수는 HTTP 오류(`502 Bad Gateway` 등), GraphQL `errors`(메시지를 `; `로 연결), 빈 `data`를 모두 예외로 바꿔 배너에 보여 줍니다.

## 5. 화면 구성

위에서 아래 순서입니다. 넓은 화면에서는 일부 카드가 두 열로 나란히 놓입니다.

| 카드 | 컴포넌트 | 사용하는 데이터 | 표현 |
|---|---|---|---|
| 헤더 | `App`, `FxLine` | `settings.title`, 평가 기준일, 전략 개정일, `fxRates` | 텍스트, 마지막 갱신 시각(브라우저 시간대) |
| KPI | `KpiRow` | `totalValue`, 주식 위험자산 비중, `topHoldings[0]`, 경고 수 | 큰 숫자(48px) 1개 + 지표 3개 |
| 내 분류 현황 | `ClassificationStatus` | `sectorCoverage`, `unclassifiedStockCount`, `unclassifiedValue` | 주식 평가액 중 내 섹터에 배정한 비율, 미분류 금액과 설정 바로가기 |
| 자산군 배분 | `AssetClassCard` | `assetClasses` | 현재/목표 **분할 막대** 2줄 + 표(항상 표시) |
| 점검 알림 | `AlertsCard` | `alerts` | 레벨 배지 + 메시지 목록 |
| 섹터 배분 | `SectorCard` | `sectors`, `unclassifiedEquityValue` | **목표 미터 목록**(현재 막대, 목표 눈금, 상한 눈금) ↔ 표 전환 |
| 상위 10개 종목 | `TopHoldingsCard` | `topHoldings`, `singleHoldingMaxWeight` | **순위 막대** + 단일 종목 한도 선. 여러 계좌의 같은 종목은 서버가 합산 |
| 섹터 그룹 합산 점검 | `GroupsCard` | `sectorGroups`, `owners` | 목표 미터 목록 + 소유자별 표 |
| 보조 노출 · 전략 태그 | `ExposuresCard` | `exposures`, `strategyTags` | 순위 막대 ↔ 표 전환 |
| 전략 원칙 · 점검 규칙 | `NotesCard` | `settings`(한도 규칙, `notes`) | 규칙 3개 + markdown 메모 |
| 섹터 변경 이력 | `SectorChangesCard` | `sectorChanges` | 표 (시각은 서버가 준 UTC 그대로) |

**계좌와 보유 종목**

- 계좌 목록은 원화 평가액, 전체 포트폴리오 대비 비중, 보유 건수를 보여 줍니다. 보유 건수를 누르면 해당 계좌의 보유 종목이 열립니다.
- 본인의 계좌를 추가하거나 삭제할 수 있습니다. 보유 잔고가 있는 계좌는 삭제 전에 경고를 표시하며, 확인하면 해당 계좌의 보유 잔고도 함께 삭제됩니다.
- 보유 종목 화면은 잔고 표와 모니터링·목표 종목 표를 보여 줍니다.

- 필터에서 섹터를 고르면 비중이 배정된 모든 종목을 볼 수 있습니다. 자산군, 소유자, 계좌와 함께 선택할 수 있으며 검색은 종목명·티커·메모·태그를 대상으로 합니다.
  (서버 GraphQL `holdings(query:)`는 태그를 검색하지 않는 것과 다름).
- 행은 계좌별 보유분입니다. 같은 종목을 두 계좌에 보유하면 두 줄로 나옵니다.
- 열 제목을 눌러 정렬합니다. 섹터 비중 열은 비중이 가장 큰 섹터 이름을 기준으로 정렬합니다. 기본 정렬은 원화 평가액 내림차순입니다.
- 마지막 줄에 필터 결과의 종목 수, 합계, 선택한 범위의 전체 대비 비중을 보여 줍니다.
- 필터·정렬은 브라우저에서만 처리하며, 새로고침하면 초기화됩니다.

**섹터와 벤치마크**

- `#sectors` 목록과 대시보드의 섹터명을 누르면 `#sectors?view=combined&sector=1` 같은 상세 경로가 열립니다. 개인과 가족 모두 내 섹터 ID를 사용하므로 조회 범위를 전환해도 같은 섹터가 열립니다. 계좌 필터는 같은 범위에서만 적용됩니다.
- 섹터 상세 상단의 **섹터 기여율 적용** 스위치는 기본적으로 켜져 있습니다. 섹터 탭 안에서는 다른 섹터나 ETF를 선택하거나 데이터를 갱신해도 선택이 유지됩니다. 다른 화면으로 나가거나 브라우저를 새로고침하면 기본값으로 돌아옵니다.
- 켜면 `summary.sectors[].positions`의 `valueKrw`와 `weight`로 배정액과 비중을 표시합니다. 끄면 `fullHoldings`로 평가액과 목표 대비 상태를 표시하고, 보유 종목 표는 `stocks[].valueKrw`와 `positions[].fullWeight`를 사용합니다. 관심종목은 같은 섹터에 배정된 `held: false` 종목입니다.
- **보유 종목** 카드에서 도넛을 표 위에 배치합니다. 시총 조회가 늦거나 실패해도 ETF를 포함한 전체 구성을 볼 수 있습니다. 넓은 화면에서는 보유 종목과 관심종목 카드의 너비를 3 대 2로 배분하고, 화면 폭이 980px 이하면 관심종목을 보유 종목 카드 아래에 배치합니다. **보유 비중 비교**는 두 카드 아래에서 전체 너비를 사용합니다.
- **보유 비중 비교**는 항상 첫 탭인 **시가총액**으로 열리고, 등록한 벤치마크 ETF가 그 뒤에 표시됩니다. 좌우 방향키와 Home·End 키로 탭을 전환할 수 있습니다. ETF를 보고 돌아와도 시가총액 정렬 순서가 유지됩니다.
- 시총 비교에는 시총을 확인한 보유 기업만 포함하고 ETF 비교에는 섹터의 모든 보유 종목을 포함합니다. 두 기준의 값을 한 번에 받아 스위치를 바꾸면 추가 조회 없이 금액, 비중, 시총 반영률, 차이, 배수와 정렬을 함께 전환합니다. [비중 계산과 자료 누락 처리](../docs/graphql.md#sectormarketcaps)
- 설정 → 자산배분에서 섹터명 아래 **벤치마크 ETF**를 누르면 해당 섹터의 검색창으로 이동합니다. 등록·제거는 섹터 초안에 반영됩니다. **섹터 저장**으로 변경을 확정하고 **되돌리기**로 취소합니다.
- ETF 탭에서 아직 등록되지 않은 종목을 **+ 관심종목**으로 바로 저장하면 보유·관심 목록과 비교 결과를 다시 읽습니다. 개인 화면에서 가족 전용 분류가 있는 종목을 관심 종목에 추가하면 기존 분류와 목표를 유지합니다.

**개인 전략을 만들고 가족과 공유하기**

1. **설정 → 투자철학 → 전략 가져오기와 공유**에서 예시 또는 가족의 공유본을 선택하고 자산군·섹터·그룹 목록을 펼쳐 봅니다. 예시는 자산배분만 복사하며 계좌와 잔고를 만들지 않습니다.
2. 가족의 공유본에는 자산배분과 점검 한도가 포함됩니다. 투자 원칙·개정일과 가족 보유 종목의 분류·목표는 공유할 때와 복사할 때 따로 선택합니다. 같은 자산군 코드·섹터 이름·그룹 이름의 설정은 갱신하고 나머지는 유지하므로 복사 후 목표 합계를 확인합니다.
3. 공유는 저장한 시점의 한 버전입니다. 수정 후 **새 버전 공유**를 누르면 교체됩니다. **공유 중단**은 이후의 복사를 차단합니다. 이미 받은 복사본은 유지됩니다.
4. 미분류 카드에서 **내 기준으로 분류하기**를 누르면 자산배분의 미분류 필터가 열립니다. 매도·탈퇴 후에도 **저장한 가족 종목 분류 관리**에서 내가 만든 분류를 지울 수 있습니다.
5. **가족 관리**에서 관리 권한을 이전할 때 대기 중인 초대는 취소됩니다. 탈퇴·해제 후에도 각자의 계좌와 전략은 유지됩니다. 가족 조회가 필요한 MCP 연결은 [권한 설정](../docs/mcp.md#32-인증과-origin-검사)을 확인합니다.

**전략 메모의 markdown**: 외부 라이브러리 없이 간단한 렌더러(`Cards.tsx`의 `Markdown`)를 씁니다.
지원 문법은 제목(`#`~`####`), 목록(`-`, `*`, `1.`), 굵게(`**...**`), 코드(`` `...` ``)뿐입니다. 표·링크·이미지는 일반 텍스트로 보입니다.
HTML로 바꾸지 않고 React 요소로 만들기 때문에 메모에 HTML이 들어 있어도 실행되지 않습니다.

## 6. 차트 컴포넌트

[Charts.tsx](src/components/Charts.tsx), [SectorHoldings.tsx](src/components/SectorHoldings.tsx), [SectorComparison.tsx](src/components/SectorComparison.tsx)에서 HTML, SVG와 CSS로 차트를 그립니다. 차트마다 같은 값을 표나 숫자로도 볼 수 있게 해 두었습니다.

| 컴포넌트 | 쓰는 곳 | 규칙 |
|---|---|---|
| `SegmentedBar` + `SegmentLegend` | 자산군 현재/목표 | 하나의 전체를 나눈 막대(높이 28px). 조각 사이 2px 간격, 모서리 4px. 0인 조각은 그리지 않음. 비중 라벨은 조각 안에 들어갈 때만 표시(폭 추정: 글자 수 × 7.4 + 16px) |
| `TargetMeterList` + `MeterLegend` | 섹터, 섹터 그룹 | 행마다 현재 막대(14px, 끝만 둥글게) + 목표 눈금(검정 2px) + 점검 상한 눈금(빨강). **한 목록의 모든 행이 같은 척도**를 쓰도록 축 최댓값을 공통으로 계산(`niceMax`)하고 수치 열 폭을 236px로 고정 |
| `WeightComparison` | 섹터 시총·ETF 비교 | 선택한 보유 비중과 시총·ETF 비중에 같은 척도를 사용하고 차이(%p)를 표시 |
| `SectorHoldings` | 섹터 내 보유 비중 | 반올림 전 비중으로 도넛을 그립니다. 조각이나 표의 종목명을 선택하면 해당 종목의 비중과 금액이 표시되고, 같은 항목을 다시 선택하면 고정이 풀립니다. |
| `RankedBars` | 상위 종목, 보조 노출 | 단일 색 막대, 값 라벨은 막대 끝(오른쪽 64px 확보). 선택적으로 기준선(예: 단일 종목 한도 30%) |

- **툴팁**: [Tooltip.tsx](src/components/Tooltip.tsx)의 `TooltipProvider`가 화면에 툴팁 하나를 두고, `useTip()`이 마크에 붙일 props를 만듭니다.
  마우스 hover와 **키보드 focus**(Tab 이동) 모두 같은 내용을 보여 주고, 화면 오른쪽·아래 끝에서는 반대쪽으로 뒤집힙니다.
  툴팁은 값을 먼저(굵게), 이름을 나중에 보여 줍니다.
- **상태 배지**: [StatusBadge.tsx](src/components/StatusBadge.tsx). 색만으로 의미를 전달하지 않도록 항상 아이콘 + 라벨을 함께 씁니다.

| 서버 값 | 배지 | 색 토큰 |
|---|---|---|
| `OK` | ✓ 적정 | `--status-good` |
| `OVER` | ▲ 초과 | `--status-serious` |
| `UNDER` | ▼ 부족 | `--status-warning` |
| `OVER_MAX` | ! 상한 초과 | `--status-critical` |
| 경고 `CRITICAL` / `WARNING` / `INFO` | 위험 / 주의 / 참고 | critical / warning / 회색 |

## 7. 스타일과 색

[styles.css](src/styles.css)와 [sectors.css](src/sectors.css)에 스타일을 정의하며, CSS 프레임워크는 쓰지 않습니다. 색은 CSS 변수(역할 토큰)로만 참조합니다.

| 토큰 | 용도 |
|---|---|
| `--page`, `--surface-1`, `--border`, `--hover` | 배경, 카드 면, 테두리, hover 배경 |
| `--text-primary`, `--text-secondary`, `--text-muted` | 글자 (데이터 색을 글자에 쓰지 않음) |
| `--grid`, `--axis` | 격자선, 축선 (실선 1px) |
| `--series-1` ~ `--series-8` (+ `-ink`) | 범주 색과 그 위 글자색. 자산군은 서버의 `sort_order` 순서대로 1, 2, 3...번 색 |
| `--status-good` · `-warning` · `-serious` · `-critical` · `-info` | 상태 전용 색 (범주 색으로 쓰지 않음) |

- **다크 모드**: OS 설정(`prefers-color-scheme: dark`)을 따릅니다. 다크 값은 라이트 값을 뒤집은 것이 아니라 어두운 배경에 맞춰 따로 고른 값입니다.
- **팔레트 검증**: 범주 색 1~4번은 색각 이상 시뮬레이션 구분도, 일반 시야 구분도, 배경 대비를 검사기로 확인했습니다.
  라이트 모드의 3번(청록)과 4번(노랑)은 배경 대비가 3:1보다 낮아서, 자산군 차트에는 범례·조각 라벨·표를 항상 함께 둡니다.
- 단일 계열 차트(섹터·종목·태그)는 1번 색 하나만 씁니다. 색은 항목을 구분할 때만 늘립니다.
- 자산군이 9개 이상이면 9번째부터 8번 색을 같이 쓰게 되어 색으로 구분할 수 없습니다. 자산군은 8개 이하로 유지하세요.
- **반응형**: 1080px 이하에서 두 열 카드가 한 열로, KPI가 두 열로 바뀝니다. 760px 이하에서는 미터 목록의 이름·막대·수치가 세로로 쌓입니다.
- 표와 축의 숫자는 `tabular-nums`(자릿수 정렬), 큰 단독 숫자(KPI)는 기본 비례 숫자를 씁니다.

## 8. 숫자 표기

[format.ts](src/format.ts)의 함수로만 숫자를 표시합니다. 모두 `ko-KR` 형식입니다.

| 함수 | 예 | 쓰는 곳 |
|---|---|---|
| `fmtKrw(n)` | `74,728,665원` | 금액 전반 |
| `fmtKrwSigned(n)` | `+857,248원`, `−5,058,386원` | 목표까지 남은 금액 |
| `fmtPct(n, digits = 2)` | `37.46%` | 비중 |
| `fmtPp(n, digits = 2)` | `+6.77%p`, `−1.15%p`, `0.00%p` | 목표 대비 차이 |
| `fmtNum(n, maxDigits = 4)` | `1,693.7` | 수량, 환율 |
| `fmtMoney(n, currency)` | `$20,530.40`, `¥245,340`, `₩3,885,000` | 보유 통화 금액 (KRW·JPY는 소수 없음, 그 외 2자리) |
| `niceMax(v)` | `51.72 → { max: 60, step: 20 }` | 차트 축 최댓값과 눈금 간격 |
| `fmtKrwCompact(n)` | `7,473만원`, `1.23억원` | 현재 미사용 |

- 음수 부호는 하이픈이 아닌 마이너스 기호(`−`, U+2212)를 씁니다.
- 반올림된 원화 값은 서버가 주는 값을 그대로 씁니다. 웹에서 다시 계산하지 않습니다.

## 9. 서버 스키마와 맞추기

[api.ts](src/api.ts)의 타입은 서버 GraphQL 스키마를 **손으로 옮겨 적은 것**입니다(필드는 camelCase, enum은 대문자).

- `npm run build`는 컴포넌트가 `api.ts` 타입과 맞게 쓰는지만 검사합니다. **쿼리 문자열이 서버 스키마와 맞는지는 검사하지 않습니다.**
  쿼리에 없는 필드를 적으면 화면에서 `Unknown field ...` 오류 배너로 드러납니다.
- 쿼리를 바꿀 때는 GraphiQL(<http://127.0.0.1:8000/api/graphiql>)에서 먼저 실행해 보거나,
  `cd ../server && cargo run -q -- schema`로 현재 스키마를 확인하세요.

**대시보드에 서버 필드를 추가하는 순서**

1. 서버에 필드가 있는지 확인 (없으면 [server/README.md 8장](../server/README.md#8-스키마-변경-마이그레이션)과 [docs/graphql.md 8장](../docs/graphql.md#8-개발-메모))
2. `api.ts`의 `DASHBOARD_QUERY`에 필드 추가
3. `api.ts`의 해당 interface에 타입 추가 (nullable이면 `| null`)
4. 컴포넌트에서 사용
5. `npm run build`로 타입 검사
6. dev 서버에서 라이트·다크 모드 모두 확인

**새 카드를 추가할 때**

- `Card` 컴포넌트(제목·부제·우측 버튼 영역)로 감쌉니다.
- 차트를 넣으면 같은 값을 표로도 볼 수 있게 `ViewToggle`(차트 ↔ 표)을 두거나 표를 함께 보여 줍니다.
- 색은 7장의 토큰만 쓰고, 상태를 나타낼 때는 `StatusBadge`·`LevelBadge`를 씁니다.
- `App.tsx`의 배치에 추가합니다(두 열로 놓을 때는 `<div className="grid two">`).

## 10. 점검

자동화된 테스트는 없습니다. 수정 후에는 다음을 확인합니다.

1. `npm run build` — 타입 오류 0개
2. `npm run dev`로 화면 확인 — 라이트·다크(OS 설정 전환), 좁은 폭(1080px·760px 이하)
3. 툴팁: 마우스 hover와 Tab 키 이동 모두 확인
4. 서버를 끈 상태에서 오류 배너가 뜨는지 확인
5. 서로 다른 두 계정으로 같은 티커에 다른 섹터와 목표를 저장하고, 두 가족 화면의 합산 잔고가 같고 분류가 다른지 확인
6. 설정에 저장하지 않은 원칙을 입력하고 조회 범위 전환을 취소한 뒤 초안이 남는지 확인
7. 가족 전용 종목을 분류하고 개인 화면에서 관심 종목·미보유 알림에 포함되지 않는지 확인
8. 투자 원칙을 포함한 공유본을 다른 계정에서 복사하고, 공유 중단 뒤에도 복사한 계정의 원칙이 유지되는지 확인

화면 전체를 이미지로 남겨 비교하려면 Chrome headless를 쓸 수 있습니다(macOS 경로 기준, `preferredColorScheme=1`은 라이트 모드).

```bash
"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --headless=new --hide-scrollbars \
  --window-size=1440,3600 --virtual-time-budget=5000 --blink-settings=preferredColorScheme=1 \
  --screenshot=/tmp/dashboard.png http://127.0.0.1:8000/
```

## 11. 제한과 주의

- 가족 전체 화면에서도 다른 사람의 계좌는 조회 전용입니다. 엑셀 가져오기와 API 연동은 항상 내 원장에 적용됩니다. 서버를 외부에 열 때의 주의는 [server/README.md 9.4](../server/README.md#94-외부-노출과-배포)를 보세요.
- 별도 라우터 없이 URL 해시(`#dashboard`, `#accounts`, `#holdings`, `#settings`)로 화면을 전환합니다. 서버의 정적 파일 서버에는 SPA fallback이 없으므로, 경로 기반 화면을 추가하려면 서버 쪽 수정이 필요합니다.
- 갱신 주기(30초)는 `App.tsx`의 `POLL_MS` 상수입니다.
- 문구는 한국어로 고정되어 있습니다(다국어 처리 없음).
- 변경 이력 시각은 서버가 저장한 UTC를 그대로 표시하고, 헤더의 '갱신' 시각만 브라우저 시간대입니다.
