# Stock API 목록

Stock이 호출하는 외부 서비스와 Stock이 제공하는 API를 저장소 구현 기준으로 정리했습니다. 각 호출의 메서드, 경로, 인증 방식과 용도를 설명합니다.

## 1. 인증 없이 조회하는 공개 데이터

### 네이버 증권

서버는 다음 경로를 HTTPS `GET`으로 요청합니다. API 키, 로그인 쿠키, 액세스 토큰 없이 조회합니다.

| 호출 URL | 전달하는 값 | Stock에서 사용하는 데이터 |
|---|---|---|
| `https://finance.naver.com/api/sise/etfItemList.nhn` | 없음 | 국내 상장 ETF 코드와 상품명. ETF 검색과 시가총액 비교의 ETF 제외 판정에 사용 |
| `https://m.stock.naver.com/front-api/stock/domestic/etf/component/list?code={code}` | 국내 ETF 종목코드 | 공개 상위 10개 구성종목의 이름, 종목코드, 편입 비중과 제공되는 경우 기준일 |
| `https://m.stock.naver.com/front-api/stock/foreign/etf/portfolio?code={code}` | 미국 ETF 조회 코드. 처음에는 NASDAQ 상품에 `.O`를 붙이고 그 외에는 티커를 사용 | 공개 상위 10개 구성종목의 이름, 종목코드, 편입 비중과 제공되는 경우 기준일 |
| `https://m.stock.naver.com/front-api/search/autoComplete?query={query}&target=stock` | 모니터링 종목 검색어, 비중을 받지 못한 미국 ETF의 티커 또는 편입 내역에 티커가 없는 종목명 | 공개 종목 목록과 ETF·개별 시세 조회용 코드 |
| `https://m.stock.naver.com/api/stock/{code}/basic` | 국내 종목코드 | 종목명, 코드, 거래소와 거래 상태 확인 |
| `https://api.stock.naver.com/stock/{code}/basic` | 해외 종목코드와 필요한 거래소 접미사 | 현지 티커, 종목명, 거래소와 거래 상태 확인 |
| `https://polling.finance.naver.com/api/realtime/domestic/stock/{codes}` | 쉼표로 연결한 국내 종목코드 | `marketValueFullRaw`에서 원화 시가총액 조회 |
| `https://polling.finance.naver.com/api/realtime/worldstock/stock/{codes}` | 쉼표로 연결한 해외 종목코드와 필요한 거래소 접미사 | `marketValueKrwRaw`에서 원화 환산 시가총액 조회 |

ETF 검색어는 서버가 내려받은 명부에서 처리합니다. 미국 ETF의 편입 비중을 하나도 받지 못하면 해당 티커로 네이버 자동완성을 조회합니다. 티커가 정확히 일치하는 미국 ETF가 하나이고 `reutersCode`가 기존 요청과 다를 때만 한 번 더 조회합니다. 예를 들어 섹터에 저장한 `HUMN`은 그대로 두고 비중 조회와 자료 링크에는 `HUMN.K`를 사용합니다. 연결 실패, 요청 제한, 서버 장애가 발생하면 네이버 재조회를 건너뜁니다.

편입 내역에 티커가 없으면 공개 종목명으로 검색합니다. 대소문자, 마침표, 연속 공백을 정규화한 뒤 이름이 일치하는 후보가 하나이고 개별 시세에서 같은 종목과 거래소가 확인되면 티커를 채웁니다. 시총은 섹터 비교에 쓰며, 원장의 현재가 갱신은 아래 증권사 연동이 담당합니다. [ETF 명부](../server/src/research/catalog.rs) · [ETF 편입 비중](../server/src/research/funds.rs) · [시가총액](../server/src/research/market_caps.rs)

### Nasdaq Trader와 운용사 보유내역

| 공급자 | HTTPS `GET` URL | Stock에서 사용하는 데이터 |
|---|---|---|
| Nasdaq Trader | `https://www.nasdaqtrader.com/dynamic/SymDir/nasdaqlisted.txt` | NASDAQ 상장 명부에서 ETF로 표시된 상품 |
| Nasdaq Trader | `https://www.nasdaqtrader.com/dynamic/SymDir/otherlisted.txt` | 기타 미국 거래소 상장 명부에서 ETF로 표시된 상품 |
| iShares · SOXX | `https://www.ishares.com/us/products/239705/ishares-semiconductor-etf/latest-holdings.csv` | 운용사가 공개한 보유내역, 편입 비중, 기준일 |
| iShares · ICLN | `https://www.ishares.com/us/products/239738/ishares-global-clean-energy-etf/latest-holdings.csv` | 운용사가 공개한 보유내역, 편입 비중, 기준일 |
| iShares · IVV | `https://www.ishares.com/us/products/239726/ishares-core-sp-500-etf/latest-holdings.csv` | 운용사가 공개한 보유내역, 편입 비중, 기준일 |
| Roundhill · 통합 | `https://www.roundhillinvestments.com/assets/data/filepointroundhill.40ru.ru_holdings_{MMDDYYYY}.csv` | `Account`가 요청한 ETF 티커와 일치하는 행의 구성종목명, 거래소별 티커, 편입 비중 |
| Roundhill · RAM | `https://www.roundhillinvestments.com/assets/data/rex_data/rex_ram_holdings_{YYYYMMDD}.csv` | 통합 파일에 없는 RAM의 별도 보유내역 |

웹과 MCP는 SOXX·ICLN·IVV에 iShares CSV를 사용합니다. MCP `compare_sector_etf`에는 `https://www.ishares.com/us/products/{id}/{slug}` 형식의 미국 iShares 상품 URL도 넘길 수 있습니다. 서버가 `/latest-holdings.csv`를 붙여 조회합니다. [명부 처리](../server/src/research/catalog.rs) · [상품별 CSV 주소와 URL 처리](../server/src/research.rs) · [편입 자료 선택](../server/src/research/funds.rs)

그 밖의 상장 ETF는 네이버 증권을 먼저 조회합니다. 미국 상장 명부에서 Roundhill 상품으로 확인된 ETF는 네이버 조회 코드 보정 후에도 비중이 하나도 없거나 조회에 실패하면 [운용사 CSV](../server/src/research/roundhill.rs)를 자동으로 조회합니다. 네이버에 비중이 일부라도 있으면 그 결과만 사용합니다.

- 최근 7일 중 주말을 건너뛰고 최신 파일부터 최대 8초 동안 확인합니다. 통합 명세의 `Date`는 다음 영업일일 수 있어 실제 보유 기준일은 파일명에서 읽습니다.
- 현금·통화·머니마켓 항목을 제외하고 `Weightings`가 높은 순으로 최대 10개를 비교합니다. ETF 전체 대비 공시 비중을 그대로 사용합니다. 국채·스왑·옵션 등은 비중을 표시하되 원장의 주식과 연결하거나 관심종목으로 추가하지 않습니다.
- 웹 비교 탭에 사용한 출처와 기준일이 표시됩니다. 예를 들어 [HUMN](https://www.roundhillinvestments.com/etf/humn/)은 네이버에서 비중이 조회되면 네이버 증권이, 운용사 자료를 사용하면 Roundhill이 표시됩니다.

서버는 ETF 명부를 6시간(일부 시장 조회 실패 시 1분), 시총을 15분(응답에서 시총을 확인하지 못한 경우 1분), 비중이 있는 웹 ETF 편입 내역을 30분 동안 재사용합니다. 만료 후 첫 요청에서 다시 조회합니다. MCP의 ETF 비교는 호출할 때마다 편입 내역을 가져옵니다. [캐시와 출처](../server/README.md#섹터-비교-자료)

### 미국 ETF 편입 비중을 직접 확인할 때

네이버에 비중이 없으면 [ETFIQ 공개 데이터](https://etfiq.com/data/)에서 지원하는 미국 ETF를 API 키 없이 확인할 수 있습니다. 서버가 자동으로 호출하지는 않습니다.

- [HUMN 상위 종목 JSON](https://etfiq.com/funds/humn/holdings/index.json)에서 `source.book_date`는 기준일, `source.url`은 운용사 원본, `top_positions[].weight_pct`는 ETF 전체 대비 비중(%)입니다. 다른 ETF는 경로의 `humn`을 소문자 티커로 바꿉니다.
- [HUMN 전체 내역 JSON](https://etfiq.com/data/books/humn.json)에는 현금성 자산과 파생상품 관련 정보도 있습니다. 네이버와 기준일 및 상위 종목에 포함하는 자산이 다를 수 있으므로 각각의 출처와 기준일을 구분해 확인합니다.

## 2. 증권사 Open API

증권사별로 토큰을 발급받아 조회 요청에 사용합니다. 보유종목을 원장에 동기화하려면 연동 설정과 원장에 대상 계좌를 등록합니다. 연동에서 환율, 현재가, 보유종목 조회를 설정할 수 있으며 자동 조회 주기는 한국 시간 기준 12시간·1일·7일 중 선택합니다. 수동 **Sync**로도 실행할 수 있습니다. 아래 표의 거래 업무 경로는 모두 조회용입니다. [설정 및 실행 방식](../server/README.md#외부-api-연동)

### KB증권

기본 주소는 `https://developer.kbsec.com:32484`입니다. 토큰은 App Key와 App Secret을 `dataBody`에 담아 발급받습니다. 이후 조회는 `appKey` 헤더와 `Authorization: Bearer`를 사용하고, 요청 본문은 `dataHeader`(호출 환경의 IP·MAC 정보)와 `dataBody`로 구성합니다.

| 메서드 | 경로 | 용도 |
|---|---|---|
| `POST` | `/oauth2/token` | `grantType=client_credentials`, `appKey`, `appSecret`으로 토큰 발급 |
| `POST` | `/api/v1/ivu10210` | 국내 당일 거래대금 상위 30종목 (`candidates`) |
| `POST` | `/api/v1/ivm10050` | 국내 종목 기업개요 (`company`) |
| `POST` | `/api/v1/ivu10140` | 국내 현재가 (`quote`) |
| `POST` | `/api/v1/gss10030` | 해외 현재가 (`quote`). 거래소 코드와 종목코드 전달 |
| `POST` | `/api/v1/iva60190` | 환율종합 (`fx`). 연동 설정의 KB 연결 테스트에도 사용 |
| `POST` | `/api/v1/ssqm1801` | 인증된 계좌의 국내 보유주식 (`domestic_balance`) |
| `POST` | `/api/v1/spqm2226` | 인증된 계좌의 해외주식 잔고평가 (`overseas_balance`) |

KB 잔고 요청은 설정에 저장한 계좌번호를 공급자에게 전달하지 않습니다. Stock은 API 키에 연결된 계좌로 사용자가 지정한 계좌번호를 원장 반영에 사용합니다. 현재가·환율·잔고 동기화 외에 MCP `query_kb`로 표의 조회를 직접 실행할 수 있습니다. [호출 구현](../server/src/kb.rs) · [MCP 입력 명세](mcp.md#query_kb)

### 한국투자증권

기본 주소는 `https://openapi.koreainvestment.com:9443`입니다. 실전계좌용 App Key와 App Secret으로 JSON 토큰 요청을 보냅니다. 조회 요청에 Bearer 토큰과 `appkey`, `appsecret`, `tr_id`, `tr_cont`, `custtype: P` 헤더를 사용합니다. 잔고 조회에는 계좌번호 앞 8자리(`CANO`)와 상품코드 2자리(`ACNT_PRDT_CD`)를 전달합니다. [호출 구현](../server/src/integrations/kis.rs)

| 메서드 | 경로 | TR / 용도 |
|---|---|---|
| `POST` | `/oauth2/tokenP` | `client_credentials` 토큰 발급 |
| `GET` | `/uapi/domestic-stock/v1/trading/inquire-balance` | `TTTC8434R` · 국내주식 잔고 |
| `GET` | `/uapi/overseas-stock/v1/trading/inquire-present-balance` | `CTRP6504R` · 해외 체결기준 잔고 |
| `GET` | `/uapi/domestic-stock/v1/quotations/inquire-price` | `FHKST01010100` · 국내 현재가 |
| `GET` | `/uapi/overseas-price/v1/quotations/price` | `HHDFS00000300` · 해외 현재가 |

### 키움증권

기본 주소는 `https://api.kiwoom.com`입니다. 실전계좌용 App Key와 App Secret을 `appkey`, `secretkey`로 보냅니다. 조회는 Bearer 토큰과 `api-id` 헤더를 사용하며, 잔고 연속 조회에는 `cont-yn`과 `next-key`를 사용합니다. 호출 서버의 공인 IP를 키움증권에 등록합니다. [호출 구현](../server/src/integrations/kiwoom.rs) · [연동 설정](../server/README.md#외부-api-연동)

| 메서드 | 경로 | TR / 용도 |
|---|---|---|
| `POST` | `/oauth2/token` | `client_credentials` 토큰 발급 |
| `POST` | `/api/dostk/acnt` | `ka00001` · 연결 계좌번호 조회 및 확인 |
| `POST` | `/api/dostk/acnt` | `kt00018` · 국내 KRX 주식 잔고 |
| `POST` | `/api/us/acnt` | `ust21070` · 미국주식 잔고 |
| `POST` | `/api/dostk/stkinfo` | `ka10001` · 국내 현재가 |
| `POST` | `/api/us/mrkcond` | `usa20100` · 미국 현재가 |

### 토스증권

기본 주소는 `https://openapi.tossinvest.com`입니다. Client ID와 Client Secret(`client_id`, `client_secret`)으로 폼 방식 토큰 요청을 보냅니다. 조회는 Bearer 토큰을 사용하며, 잔고 요청에는 계좌 목록에서 찾은 `accountSeq`를 `X-Tossinvest-Account`에 넣습니다. 호출 서버의 공인 IP를 토스증권에 등록합니다. [호출 구현](../server/src/integrations/toss.rs) · [연동 설정](../server/README.md#외부-api-연동)

| 메서드 | 경로 | 용도 |
|---|---|---|
| `POST` | `/oauth2/token` | `client_credentials` 토큰 발급 |
| `GET` | `/api/v1/accounts` | 종합매매 계좌 목록에서 등록 계좌에 해당하는 `accountSeq` 확인 |
| `GET` | `/api/v1/holdings` | 선택한 계좌의 보유종목 조회 |
| `GET` | `/api/v1/prices` | `symbols`에 쉼표로 연결한 국내·미국 종목의 현재가 조회. 한 요청에 최대 200개 |
| `GET` | `/api/v1/exchange-rate` | `baseCurrency=USD`, `quoteCurrency=KRW`로 USD/KRW 매매기준율 조회 |

### LS증권

기본 주소는 `https://openapi.ls-sec.co.kr:8080`입니다. 개인 실전계좌용 App Key와 App Secret을 `appkey`, `appsecretkey`로 보냅니다. 조회는 Bearer 토큰과 `tr_cd` 헤더를 사용하며, 연속 조회에는 `tr_cont`와 `tr_cont_key`를 사용합니다. 잔고 응답의 계좌번호를 연동에 등록한 번호와 대조합니다. [호출 구현](../server/src/integrations/ls.rs)

| 메서드 | 경로 | TR / 용도 |
|---|---|---|
| `POST` | `/oauth2/token` | `client_credentials`, `scope=oob`로 토큰 발급 |
| `POST` | `/stock/accno` | `CSPAQ12300` · 국내주식 잔고 및 계좌 확인 |
| `POST` | `/overseas-stock/accno` | `COSOQ00201` · 미국주식 잔고(소수점 보유분 포함) |
| `POST` | `/stock/market-data` | `t1102` · 국내 현재가 |
| `POST` | `/overseas-stock/market-data` | `g3101` · 미국 현재가 |

## 3. 은행 환율 API

| 공급자 | 메서드와 주소 | 인증 | 용도 |
|---|---|---|---|
| 한국수출입은행 (`koreaexim`) | `GET https://oapi.koreaexim.go.kr/site/program/financial/exchangeJSON` | API Key를 `authkey` 쿼리 매개변수로 전달 | `data=AP01`, `searchdate=YYYYMMDD`로 매매기준율 조회. 당일 자료가 없으면 한국 날짜 기준 최대 10일 전까지 조회 |
| 하나은행 (`hana`) | `STOCK_HANA_FX_SPEC`가 가리키는 명세의 HTTPS `url`. 기본 `GET`, `post: true`이면 `POST` | 발급받은 API Key를 명세의 `key_header`에 설정 | 승인 명세에 정의된 JSON 응답에서 통화와 매매기준율을 읽음. 고정 헤더와 요청 본문도 명세로 지정 가능 |

환율은 외화 1단위당 원화로 환산합니다. KB증권과 토스증권도 환율 공급자로 선택할 수 있으며 실제 호출은 각 증권사 표에 있습니다. [호출 및 환산 구현](../server/src/integrations/market.rs) · [하나은행 명세 설정](../server/README.md#하나은행-승인-명세-지정)

## 4. Google 로그인 API

웹 로그인과 MCP OAuth 승인에서 같은 Google 로그인 흐름을 사용합니다. 서버 설정은 `ROCKET_GOOGLE_CLIENT_ID`, `ROCKET_GOOGLE_CLIENT_SECRET`이며 등록할 콜백은 Stock의 공개 주소 뒤에 `/api/auth/google/callback`을 붙인 URL입니다. 사용자는 Google 페이지에서 인증하고 Stock은 승인 코드와 확인된 이메일을 사용합니다. [로그인 구현](../server/src/auth.rs) · [배포 설정](../k8s/README.md)

| 호출 주체 | 메서드와 URL | 인증 및 용도 |
|---|---|---|
| 브라우저 | `GET https://accounts.google.com/o/oauth2/v2/auth` | Client ID, 콜백, `openid email` 범위, state, PKCE를 전달해 로그인 시작 |
| Stock 서버 | `POST https://oauth2.googleapis.com/token` | 승인 코드, Client ID, Client Secret, 콜백, PKCE verifier를 폼으로 보내 액세스 토큰 발급 |
| Stock 서버 | `GET https://openidconnect.googleapis.com/v1/userinfo` | Google Bearer 토큰으로 사용자 식별자와 이메일의 확인 여부 조회 |

## 5. Stock 서버가 제공하는 API

### REST 및 GraphQL

표에 달리 표시한 경우를 제외하면 Google 로그인 후 발급된 Stock `portfolio_session` 쿠키가 필요합니다. 원장 범위를 받는 API에서 `X-Portfolio-View`의 기본값은 `personal`이며 `combined`로 가족 통합 화면을 조회할 수 있습니다. 쓰기 작업에는 각 라우트의 원장·가족 권한이 적용됩니다. [라우트 등록](../server/src/web.rs) · [로그인과 가족 권한](../server/src/auth.rs) · [원장 범위](../server/src/family.rs)

| 메서드 | 경로 | 용도 및 인증 예외 |
|---|---|---|
| `GET` | `/api/health` | 프로세스 생존 확인. 인증 없이 `ok` 반환 |
| `GET` | `/api/auth/session` | 로그인 여부 확인. 인증 없이 호출 가능하며 세션이 있으면 사용자·가족·초대 정보와 `is_system_admin` 반환 |
| `GET` | `/api/auth/google` | Google 로그인 시작. `mcp=true`일 때 진행 중인 MCP 승인에 연결 |
| `GET` | `/api/auth/google/callback` | Google 콜백. 로그인 흐름 쿠키의 state와 승인 코드 확인 후 Stock 세션 발급 |
| `POST` | `/api/auth/logout` | 웹 세션 폐기 |
| `GET`, `POST`, `DELETE` | `/api/auth/mcp-token` | MCP 개인 토큰 상태 조회, 발급·교체, 폐기. `POST`에 `family_read=true`를 지정하면 가족 조회 허용 |
| `GET`, `POST` | `/api/graphql` | 읽기 전용 GraphQL. `GET`은 쿼리 매개변수, `POST`는 JSON 본문 사용 |
| `GET` | `/api/graphiql` | 인증 없이 GraphiQL 페이지 열기. 이 페이지에서 보내는 GraphQL 조회에는 세션 필요 |
| `POST` | `/api/accounts` | 계좌 등록·수정 |
| `DELETE` | `/api/accounts`, `/api/accounts/<id>` | `ids` 목록 또는 경로의 ID로 계좌 삭제 |
| `POST` | `/api/market-data` | 시세·환율·평가 기준일 입력 및 잔고 재평가 |
| `POST` | `/api/holdings` | 계좌별 잔고 등록·수정 |
| `DELETE` | `/api/holdings`, `/api/holdings/<id>` | `ids` 목록 또는 경로의 ID로 잔고 삭제 |
| `POST` | `/api/stocks` | 관리·모니터링 종목 등록·수정. 자산배분 신규 추가는 최상위 `create_only=true`로 기존 종목 덮어쓰기를 방지 |
| `DELETE` | `/api/stocks`, `/api/stocks/<id>` | `ids` 목록 또는 경로의 ID로 보유 잔고가 없는 종목 삭제 |
| `GET` | `/api/me/stocks` | 내 원장의 원본·계좌별 유효 잔고·배분·메모 및 변경 확인용 `revision` 조회. 가족 합산 보기에서도 본인 원장으로 한정 |
| `GET`, `POST` | `/api/me/stocks/recheck` | 내 미확인 보유 주식과 연결 후보·보류 사유 및 최근 정정 이력 100건. 선택한 `[{id,revision}]`을 다시 검증한 뒤 한 번에 적용. 대표가 있으면 대표 설정을 유지 |
| `POST` | `/api/me/stocks/ticker-quote`, `/api/me/stocks/<id>/ticker`, `/api/me/stocks/<id>/parent`, `/api/me/stocks/<id>/display-name` | 네이버 시세 확인 및 개인 정정. 쓰기는 아래 관리자용 입력에 `expected_revision`을 추가. 변경된 잔고는 409 |
| `POST` | `/api/me/stocks/<id>/split` | `account_id` 및 `expected_revision`으로 미확인 원본에서 한 계좌만 분리. 목표는 기존 종목에만 남긴다 |
| `POST` | `/api/me/stocks/<id>/parent` | 대표를 지정하면 `expected_target_revision`도 전달. `copy_sectors`, `copy_target`, `copy_note`는 기본 거짓이며 선택 시 `reason` 필수. 연결을 해제해도 복사한 대표 설정은 유지 |
| `GET` | `/api/admin/stocks` | 관리자 본인 원장의 보유·관심 종목과 연결된 원본 조회. `id`와 `parent_id`는 원장 안의 ID이며 `name`, `symbol`, 정규화한 `symbol_key`, `display_name`, `asset_class`도 반환 |
| `POST` | `/api/admin/stocks/ticker-quote` | 관리자가 `{ "symbol": "COHR" }`로 네이버 시세 확인 |
| `POST` | `/api/admin/stocks/<id>/ticker` | 가족 관리자가 `symbol`과 현재 `expected_symbol`을 전달해 네이버 시세 재확인 후 내 종목의 티커 변경 |
| `POST` | `/api/admin/stocks/<id>/parent` | 티커 없는 원본에 `{"parent_id":2,"expected_parent_id":null,"expected_parent_symbol":"COHR"}`로 대표 종목 지정. 해제 시 `parent_id`와 `expected_parent_symbol`을 `null`로 보내고 기존 대표 ID를 `expected_parent_id`로 전달 |
| `POST` | `/api/admin/stocks/<id>/display-name` | 티커 보유 종목에 `{"display_name":"코히런트","expected_display_name":null,"expected_symbol":"COHR"}`로 표시명 저장. 공백을 제거한 뒤 빈 문자열이면 원본명 사용 |
| `GET` | `/api/admin/stock-catalog` | 시스템 관리자 전용. 공통 종목 `masters`와 별칭 `aliases` 전체 조회 |
| `POST` | `/api/admin/stock-masters/create` | 시스템 관리자가 검증한 표준명·코드·거래소를 `value`로 전달. 과거 코드의 새로운 상장은 `confirm_reuse=true`로 명시. 엑셀 코드만으로 재사용 종목을 자동 연결하지 않음 |
| `POST`, `DELETE` | `/api/admin/stock-masters/<id>` | 시스템 관리자 전용. 공통 ID로 표준명·티커·거래소 수정 또는 참조가 없는 종목 삭제 |
| `POST` | `/api/admin/stock-aliases/create` | 시스템 관리자 전용. `broker`, `alias_name`, `stock_master_id`, `symbol`로 별칭 추가 또는 공유 재개 |
| `POST`, `DELETE` | `/api/admin/stock-aliases` | 시스템 관리자 전용. 증권사, 별칭, 연결할 공통 종목을 수정하거나 한 연결만 삭제 |
| `POST` | `/api/import-xlsx` | 지원하는 증권사 잔고 파일(`.xlsx`, `.xls`, `.csv`)을 multipart로 업로드하고 원장에 반영. `dry_run=true`로 계좌별 `changes`(근거·삭제·중복·충돌), `duplicate_groups`(종목·통화별 중복 의심 합계)와 `preview_id`를 얻고 동일 파일·환율과 확인 번호를 함께 전송해 확정. 사이에 원장·결과가 바뀌면 409로 취소. 기존 직접 호출도 지원. 티커가 없고 미연결인 보유 주식의 원본명은 `unresolved_stocks`에 반환 |
| `POST` | `/api/import-xlsx-path` | 서버에 있는 잔고 파일을 JSON의 `file_path`로 지정해 반영. `dry_run` 및 `preview_id` 검증 지원. 세션과 운영자 Bearer 토큰(`ROCKET_XLSX_PATH_IMPORT_TOKEN`) 모두 필요 |
| `POST` | `/api/allocation/asset-classes` | 자산군 일괄 저장 |
| `POST` | `/api/allocation/sectors` | 섹터 및 벤치마크 ETF 코드 목록 일괄 저장 |
| `POST` | `/api/allocation/stocks` | 종목별 자산군, 섹터 기여 비중, 목표 비중 일괄 저장 |
| `GET` | `/api/allocation/family-classifications` | 내 원장에 저장한 가족 전용 종목 분류 조회 |
| `DELETE` | `/api/allocation/family-classifications/<id>` | 가족 전용 분류 항목 삭제 |
| `POST` | `/api/sectors/<id>/watchlist` | `etf`, `symbol`로 해당 섹터의 벤치마크 구성종목을 추가. 유사한 보유 원본이 있으면 `reviewed`에 확인한 `unresolvedIds`를 전달. 기존 종목·후보 변경 시 409 |
| `GET` | `/api/stocks/search?query={query}` | 종목명·티커·코드로 네이버 증권을 검색하고 표시 정보, 등록 여부와 유사한 미확인 보유 주식 `unresolved_ids`를 반환 |
| `POST` | `/api/stocks/watchlist` | 검색 결과의 `code`로 시세를 확인하고 내 원장에 모니터링 종목으로 추가. 이미 등록된 종목은 409 반환. 유사 후보가 있으면 `reviewed`에 확인한 ID 배열 필요 |
| `POST` | `/api/strategy/settings` | 내 전략 원칙, 개정일, 한도 등 설정 변경 |
| `GET` | `/api/strategy/templates` | 예시 전략과 가족이 공유한 전략 조회 |
| `POST` | `/api/strategy/copy` | 지정한 전략 버전을 내 원장으로 복사 |
| `POST`, `DELETE` | `/api/family/strategy` | 내 전략 공유 및 공유 해제 |
| `POST` | `/api/family/invitations` | 가족 관리자가 이메일로 초대 생성 |
| `POST` | `/api/family/invitations/<id>/accept` | 받은 초대 수락 |
| `DELETE` | `/api/family/invitations/<id>` | 보낸 초대 취소 또는 받은 초대 거절 |
| `POST` | `/api/family/leave` | 가족 구성원이 본인 탈퇴 |
| `DELETE` | `/api/family/members/<id>` | 가족 관리자가 구성원을 해제 |
| `POST` | `/api/family/transfer/<id>` | 가족 관리 권한 이전 |
| `GET` | `/api/integrations` | 연결 상태, 자동 조회 설정, 최근 실행 결과 조회 |
| `POST` | `/api/integrations/schedule` | 자동 조회 주기와 환율·현재가 공급자 저장 |
| `POST`, `DELETE` | `/api/integrations/connections/<provider>` | 공급자별 연결 설정 저장 또는 해제. 공급자 코드는 `kb`, `kis`, `kiwoom_rest`, `toss`, `ls`, `koreaexim`, `hana` |
| `POST` | `/api/integrations/sync` | 현재 연동 설정으로 수동 동기화 시작. 접수 시 `202` 반환 |
| `GET`, `POST`, `DELETE` | `/api/integrations/kb` | KB Open API 키 연결 상태 조회, 키 쌍 저장, 연결 해제 |
| `POST` | `/api/integrations/kb/test` | 저장된 KB 키로 환율 조회 후 연결 확인 시각 갱신 |

GraphQL 쿼리는 `summary`, `stocks`, `holdings`, `accounts`, `strategy`, `sectorChanges`, `sectorMarketCaps`, `etfBenchmarks`, `etfListings`, `sectorEtf`입니다. [인자와 반환 타입](graphql.md#3-query-레퍼런스) · [REST 라우트 상세](../server/README.md#52-라우트) · [전략 공유·복사 구현](../server/src/strategy_templates.rs)

### 공통 종목과 별칭 관리

서버는 Google 인증 이메일이 `ROCKET_SYSTEM_ADMIN_EMAIL`과 일치하는지 확인합니다. 가족 대표나 기본 원장 소유자에게 자동으로 부여되는 권한은 없습니다. `X-Portfolio-View`와 무관하게 모든 사용자가 공유하는 데이터에 적용됩니다. 개인 원본을 공유하려면 시스템 관리자가 원본명과 공유할 범위를 확인해야 합니다.

- 공통 종목의 필드는 `id`, `name`, `symbol`, `exchange`입니다. `in_use`는 하나 이상의 원장이 참조하는지 나타냅니다. ID는 변경할 수 없습니다. 비워 둔 거래소는 `null`로 저장합니다. 변경한 티커는 거래소 접미사와 대소문자를 정규화한 뒤 중복을 검사합니다.
- `listings`는 공통 종목별 현재·과거 코드, 시장, 출처와 검증 여부를 담습니다. 시각은 앱에서 확인한 UTC 기록이며 이관 이전 시작일은 미상입니다. 표준명을 수정할 때 기존 개인 원본명을 보존합니다. `usage`는 개인 정보 없이 원장 참조 수만 집계합니다.
- 별칭의 복합 키는 `broker`, `alias_name`, `stock_master_id`입니다. `broker`가 빈 문자열이면 공통 별칭입니다. `symbol`은 연결된 종목을 확인하는 값이고, `ambiguous`는 동일한 증권사와 별칭에 여러 종목이 연결된 상태를 뜻합니다.
- 내 원장의 대표 연결과 티커 저장은 기본적으로 비공개입니다. 시스템 관리자만 `share_broker`에 해당 원본의 증권사명 또는 공통을 뜻하는 빈 문자열을 명시할 수 있습니다. 개인 원본의 연결 해제와 공통 별칭 삭제는 별개입니다. 삭제·수정한 이전 키는 관리자가 다시 공유하기 전까지 자동으로 등록되지 않습니다. 공통 목록의 `events`는 최근 100건이며 `affected`는 동일 표기와 범위의 미확정 관측 건수입니다.
- 수정은 조회한 행을 `expected`, 변경할 행을 `value`에 담아 JSON으로 전달합니다. 삭제는 `expected`만 전달합니다. 저장 성공 시 `204`, 로그인하지 않으면 `401`, 권한이 없으면 `403`을 반환합니다. 입력 오류는 `400`, 원본 변경·키 중복·참조 중인 종목 삭제는 `409`입니다. [공통 종목 관리 구현](../server/src/web/stock_admin/catalog.rs)

### MCP와 MCP OAuth

| 메서드 또는 전송 | 경로 또는 실행 | 용도와 인증 |
|---|---|---|
| `POST` | `/mcp` | Streamable HTTP JSON-RPC. Stock MCP 개인 토큰 또는 OAuth 액세스 토큰을 `Authorization: Bearer`로 전달 |
| `GET`, `DELETE` | `/mcp` | 인증 검사를 거친 뒤 `405` 반환 |
| `GET` | `/.well-known/oauth-protected-resource/mcp`, `/.well-known/oauth-protected-resource` | MCP 보호 리소스 메타데이터. OAuth 활성 시 공개 |
| `GET` | `/.well-known/oauth-authorization-server` | OAuth 서버 메타데이터. OAuth 활성 시 공개 |
| `POST` | `/oauth/register` | 동적 클라이언트 등록(DCR). OAuth 활성 시 등록 요청과 리디렉션 주소를 검증 |
| `GET` | `/oauth/authorize` | OAuth 승인 시작. 클라이언트와 리디렉션 주소를 확인하고 웹 로그인·동의로 연결 |
| `GET`, `POST` | `/oauth/consent` | 로그인한 사용자가 연결 권한을 확인하고 승인·거부 |
| `POST` | `/oauth/token` | 클라이언트가 승인 코드와 PKCE verifier를 교환하거나 갱신 토큰으로 갱신 |
| `POST` | `/oauth/revoke` | 해당 클라이언트의 OAuth 토큰 폐기 |
| stdio | `stock-portfolio mcp` | 로컬 프로세스의 표준 입출력으로 JSON-RPC 호출. 원장·가족 범위는 실행 옵션으로 선택 |

JSON-RPC 메서드는 `initialize`, `ping`, `tools/list`, `tools/call`, `prompts/list`, `prompts/get`, `resources/list`, `resources/templates/list`입니다. 리소스 두 메서드는 빈 목록을 반환하며 `prompts/get`으로 [투자 전략 설정](mcp.md#start_onboarding)과 [섹터 ETF 탐색](mcp.md#find_sector_etfs) 프롬프트를 읽을 수 있습니다. [연결과 인증](mcp.md#32-인증과-origin-검사) · [OAuth 라우트](../server/src/mcp_oauth.rs)

| 용도 | `tools/call` 이름 |
|---|---|
| 외부 자료 조회 | `query_kb`, `list_etf_benchmarks`, `compare_sector_etf` |
| 개인 원장 및 전략 조회 | `list_my_positions`, `get_portfolio_summary`, `list_stocks`, `list_holdings`, `list_accounts`, `get_strategy`, `get_sector_change_history` |
| 가족 조회를 허용한 연결 | `list_family_positions`, `get_family_portfolio_summary` |
| 종목·섹터 전략 관리 | `preview_sector_allocation`, `apply_sector_allocation`, `upsert_stocks`, `delete_stocks`, `upsert_asset_classes`, `upsert_sectors`, `upsert_sector_groups`, `delete_strategy_items`, `update_settings` |
| 로컬 잔고 파일 가져오기(stdio) | `import_holdings_xlsx` |

각 도구의 인자와 반환값은 [MCP 도구 레퍼런스](mcp.md#6-도구-레퍼런스)를 참고하세요.

## 6. 운영 및 개발 도구의 요청

| 호출 주체 | 메서드와 대상 | 인증 및 용도 |
|---|---|---|
| Stock 서버 → 내부 조회 워커 | `POST` `/integration` | `STOCK_BROKER_WORKER_URL`의 HTTPS 서비스에 지정된 CA와 워커 공유 Bearer 토큰을 사용. 워커가 봉인된 자격증명으로 증권사·은행에 조회하고 응답을 반환 |
| Kubernetes → 내부 조회 워커 | `GET` `/health` | 워커 HTTPS 포트의 생존·준비 상태 확인. HTTP 인증 없이 `ok` 반환 |
| Kubernetes → Stock 서버 | `GET` `/api/health` | 서버 시작·생존·준비 상태 확인. 인증 없음 |
| CircleCI → 운영 Stock | `GET` `https://stock.ster.pe.kr/version` | 배포된 웹 빌드 버전 파일을 인증 없이 읽어 웹 빌드 필요 여부 판단 |
| CircleCI → Docker Hub | Docker Registry 호출 (`docker login`, `buildx imagetools inspect`, `regctl image copy`, `buildx imagetools create`) | Docker Hub 사용자명과 `DOCKERHUB_TOKEN`으로 로그인해 태그를 확인하고 두 아키텍처의 이미지를 게시 |
| GraphiQL을 연 브라우저 | `GET`으로 `unpkg.com`의 React, React DOM, GraphiQL JS·CSS와 `graphql.org/favicon.ico` 조회 | 인증 없이 개발 도구 리소스를 읽음. 원장 쿼리는 Stock의 `/api/graphql`로 전송 |

운영 배포 스크립트는 현재 `kubectl` 컨텍스트의 Kubernetes API를 사용합니다. 애플리케이션의 원장 저장소는 로컬 SQLite 파일 또는 `ROCKET_DATABASE_PATH`에 접속 정보가 설정된 MySQL입니다. [조회 워커와 원장 설정](../k8s/README.md#api-조회-워커) · [워커 라우트](../server/src/integrations/gateway.rs) · [배포 설정](../k8s/app/deployment.yaml) · [배포 스크립트](../k8s/scripts/deploy.sh) · [CircleCI 설정](../.circleci/config.yml) · [GraphiQL 설정](../server/src/web.rs)
