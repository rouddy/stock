//! 각 공급자의 환율과 시세를 원장 기준 통화 단위로 변환한다.
use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::Utc;
use reqwest::{Method, RequestBuilder, Url};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DbBackend, EntityTrait, QueryFilter, Set,
    Statement,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiErrorKind, Fields, credentials, kst, worker};
use crate::{
    entity::{holding, settings},
    family::Store,
    kb::{Inquiry, http_client, limited_body},
    model, ops,
};

const EXIM: &str = "https://oapi.koreaexim.go.kr/site/program/financial/exchangeJSON";
const KIS: &str = "https://openapi.koreainvestment.com:9443";
const KIWOOM: &str = "https://api.kiwoom.com";

pub(super) fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().replace(',', "").parse().ok())
        .filter(|n| n.is_finite())
}

pub(super) async fn response(request: RequestBuilder) -> Result<Value> {
    let res = request
        .send()
        .await
        .context("외부 API에 연결할 수 없습니다")?;
    let body = limited_body(res, 4 * 1024 * 1024)
        .await
        .context("외부 API 응답을 읽을 수 없습니다")?;
    serde_json::from_slice(&body).context("외부 API 응답 형식이 올바르지 않습니다")
}

fn rate_pair(unit: &str, rate: f64) -> Result<Option<(String, f64)>> {
    let unit = unit.trim().to_ascii_uppercase();
    let (currency, scale) = if let Some((currency, size)) = unit.split_once('(') {
        let scale: u32 = size.strip_suffix(')').context("환율 단위 오류")?.parse()?;
        ensure!(scale > 0, "환율 단위 오류");
        (currency, scale)
    } else {
        (unit.as_str(), 1)
    };
    let currency = ops::normalize_currency(currency)?;
    if currency == "KRW" {
        return Ok(None);
    }
    ensure!(
        rate.is_finite() && rate > 0.0,
        "유효한 환율을 받지 못했습니다"
    );
    Ok(Some((currency, rate / f64::from(scale))))
}

fn parse_exim(body: &Value) -> Result<BTreeMap<String, f64>> {
    let mut rates = BTreeMap::new();
    for row in body.as_array().context("수출입은행 환율 목록이 없습니다")? {
        ensure!(
            number(&row["result"]) == Some(1.0),
            anyhow!(ApiErrorKind::UpstreamRejected).context("수출입은행 API Key와 호출 한도를 확인하세요")
        );
        let unit = row["cur_unit"]
            .as_str()
            .context("수출입은행 통화 코드가 없습니다")?;
        if let Some((c, r)) = rate_pair(
            unit,
            number(&row["deal_bas_r"]).context("매매기준율이 없습니다")?,
        )? {
            rates.insert(c, r);
        }
    }
    Ok(rates)
}

async fn exim(key: &str) -> Result<BTreeMap<String, f64>> {
    let client = http_client();
    let today = kst(Utc::now()).date_naive();
    // 자정이나 휴일에는 당일 고시가 없으므로 직전 고시를 찾는다.
    for days in 0..=10 {
        let day = today - chrono::Days::new(days);
        let date = day.format("%Y%m%d").to_string();
        let data = response(client.get(EXIM).query(&[
            ("authkey", key),
            ("searchdate", &date),
            ("data", "AP01"),
        ]))
        .await?;
        let rates = parse_exim(&data)?;
        if !rates.is_empty() {
            return Ok(rates);
        }
    }
    bail!("최근 11일간 고시된 환율을 찾을 수 없습니다")
}

/// 기관별 승인 명세에 맞춘 하나은행 HTTPS 요청과 JSON 매핑.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HanaSpec {
    url: String,
    #[serde(default)]
    post: bool,
    key_header: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: Option<Value>,
    #[serde(default)]
    success: Option<HanaSuccess>,
    rows: String,
    currency: String,
    rate: String,
    #[serde(default)]
    units: BTreeMap<String, u32>,
}

#[derive(Deserialize)]
struct HanaSuccess {
    pointer: String,
    equals: Value,
}

fn parse_hana(spec: &HanaSpec, data: &Value) -> Result<BTreeMap<String, f64>> {
    if let Some(check) = &spec.success {
        ensure!(
            data.pointer(&check.pointer) == Some(&check.equals),
            anyhow!(ApiErrorKind::UpstreamRejected).context("하나은행 API가 요청을 거절했습니다")
        );
    }
    let rows = data
        .pointer(&spec.rows)
        .and_then(Value::as_array)
        .context("하나은행 환율 목록이 없습니다")?;
    let mut rates = BTreeMap::new();
    for row in rows {
        let currency = row
            .pointer(&spec.currency)
            .and_then(Value::as_str)
            .context("하나은행 통화 코드가 없습니다")?;
        let currency = currency.trim().to_ascii_uppercase();
        let unit = spec
            .units
            .get(&currency)
            .map_or_else(|| currency.clone(), |n| format!("{currency}({n})"));
        let rate = row
            .pointer(&spec.rate)
            .and_then(number)
            .context("하나은행 매매기준율이 없습니다")?;
        if let Some((c, r)) = rate_pair(&unit, rate)? {
            rates.insert(c, r);
        }
    }
    Ok(rates)
}

async fn hana(key: &str) -> Result<BTreeMap<String, f64>> {
    let path = std::env::var_os("STOCK_HANA_FX_SPEC")
        .context("서버에 하나은행 승인 API 명세를 설정하세요")?;
    let spec: HanaSpec = serde_json::from_slice(
        &tokio::fs::read(path)
            .await
            .context("하나은행 명세 파일을 읽을 수 없습니다")?,
    )
    .map_err(|_| anyhow::anyhow!("하나은행 명세 파일의 형식을 확인하세요"))?;
    let url = Url::parse(&spec.url).context("하나은행 API URL을 확인하세요")?;
    ensure!(
        url.scheme() == "https" && url.username().is_empty() && url.password().is_none(),
        "하나은행 HTTPS 주소를 확인하세요"
    );
    let client = http_client();
    let method = if spec.post { Method::POST } else { Method::GET };
    let mut request = client.request(method, url);
    for (name, value) in &spec.headers {
        request = request.header(name, value);
    }
    request = request.header(&spec.key_header, key);
    if let Some(body) = &spec.body {
        request = request.json(body);
    }
    parse_hana(&spec, &response(request).await?)
}

fn parse_kb_fx(data: &Value) -> Result<BTreeMap<String, f64>> {
    let mut rates = BTreeMap::new();
    let mut usd_rates = BTreeMap::new();
    for row in data["out2"]
        .as_array()
        .context("KB증권 환율 목록이 없습니다")?
    {
        let Some(code) = row["crncy_cd"].as_str().map(str::trim) else {
            continue;
        };
        // IVA60190은 USDKRWSMBS, JPYKRWCOMP처럼 통화쌍 뒤에 시세 출처를 붙인다.
        let Some(pair) = code.strip_suffix("SMBS").or_else(|| code.strip_suffix("COMP")) else {
            continue;
        };
        if pair.len() != 6 || !pair.bytes().all(|c| c.is_ascii_uppercase()) {
            continue;
        }
        let (base, quote) = pair.split_at(3);
        if base == quote {
            continue;
        }
        let Some(rate) = number(&row["cls_prc_p4"]).filter(|n| *n > 0.0) else {
            continue;
        };
        // 종가는 기준 통화 1단위당 상대 통화 값이다. 원화 직접 환율을 우선한다.
        match (base, quote) {
            ("KRW", _) => {}
            (currency, "KRW") => {
                rates.insert(currency.to_owned(), rate);
            }
            ("USD", currency) => {
                usd_rates.insert(currency, 1.0 / rate);
            }
            (currency, "USD") => {
                usd_rates.insert(currency, rate);
            }
            _ => {}
        }
    }
    if let Some(&usd_krw) = rates.get("USD") {
        for (currency, usd_per_unit) in usd_rates {
            let rate = usd_per_unit * usd_krw;
            if rate.is_finite() && rate > 0.0 {
                rates.entry(currency.to_owned()).or_insert(rate);
            }
        }
    }
    Ok(rates)
}

pub(super) async fn rates(provider: &str, keys: &Fields) -> Result<BTreeMap<String, f64>> {
    let key = keys
        .get("api_key")
        .context("설정에서 API Key를 등록하세요")?;
    match provider {
        "koreaexim" => exim(key).await,
        "hana" => hana(key).await,
        _ => bail!("지원하지 않는 환율 API입니다"),
    }
}

pub(super) type FxRates = BTreeMap<String, f64>;

pub(super) async fn fx_configured(store: &Store, provider: &str) -> Result<bool> {
    if provider == "kb" {
        Ok(crate::kb::Kb::status(&store.db).await?["configured"] == true)
    } else {
        Ok(credentials(store, provider).await?.contains_key("api_key"))
    }
}

pub(super) async fn fetch_fx(store: &Store, provider: &str) -> Result<FxRates> {
    let rate_map = match provider {
        "kb" => {
            let result = store
                .kb
                .query(
                    &store.db,
                    Inquiry {
                        kind: "fx".into(),
                        symbol: None,
                        exchange: None,
                        next_key: None,
                    },
                )
                .await?;
            parse_kb_fx(&result["data"])?
        }
        _ => {
            let keys = credentials(store, provider).await?;
            if crate::envelope::enabled() {
                serde_json::from_value(
                    worker::api(store.db.id, provider, &keys, "fx", Value::Null).await?,
                )?
            } else {
                rates(provider, &keys).await?
            }
        }
    };
    ensure!(!rate_map.is_empty(), "갱신할 환율이 없습니다");
    Ok(rate_map)
}

pub(super) async fn save_fx(store: &Store, rates: FxRates) -> Result<usize> {
    let count = rates.len();
    ops::update_market_data(
        &store.db,
        ops::MarketDataInput {
            fx_rates: Some(rates),
            ..Default::default()
        },
    )
    .await?;
    Ok(count)
}

#[derive(Clone)]
pub struct Session {
    provider: String,
    token: String,
    pub(super) expires: Instant,
}

pub(super) async fn issue_quote_session(provider: &str, keys: &Fields) -> Result<Session> {
    let key = keys
        .get("app_key")
        .context("설정에서 App Key를 등록하세요")?;
    let secret = keys
        .get("app_secret")
        .context("설정에서 App Secret을 등록하세요")?;
    let client = http_client();
    let (request, field) = if provider == "korsec" {
        (
            client.post(format!("{KIS}/oauth2/tokenP")).json(&json!({
                "grant_type": "client_credentials", "appkey": key, "appsecret": secret,
            })),
            "access_token",
        )
    } else {
        (
            client.post(format!("{KIWOOM}/oauth2/token")).json(&json!({
                "grant_type": "client_credentials", "appkey": key, "secretkey": secret,
            })),
            "token",
        )
    };
    let data = response(request).await?;
    let token = data[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(ApiErrorKind::MissingToken)
        .context("토큰 발급에 실패했습니다. API 키와 사용 권한을 확인하세요")?;
    let ttl = data["expires_in"].as_u64().unwrap_or(1800).clamp(60, 86400);
    Ok(Session {
        provider: provider.into(),
        token: token.into(),
        expires: Instant::now() + Duration::from_secs(ttl - 30),
    })
}

async fn quote_session(store: &Store, provider: &str, keys: &Fields) -> Result<Session> {
    let mut cached = store.quote_session.lock().await;
    if let Some(session) = &*cached
        && session.provider == provider
        && session.expires > Instant::now()
    {
        return Ok(session.clone());
    }
    let session = issue_quote_session(provider, keys).await?;
    *cached = Some(session.clone());
    Ok(session)
}

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct QuoteTarget {
    symbol: String,
    exchanges: &'static [&'static str],
    currency: &'static str,
}

fn target(symbol: &str) -> Option<QuoteTarget> {
    let (ticker, exchanges, currency): (_, &[_], _) = match symbol.rsplit_once('.') {
        Some((s, "KS" | "KQ")) => (s, &["KRX"], "KRW"),
        Some((s, "T" | "TSE")) => (s, &["TSE"], "JPY"),
        Some((s, "HK" | "HKS")) => (s, &["HKS"], "HKD"),
        Some((s, "SS" | "SHS")) => (s, &["SHS"], "CNY"),
        Some((s, "SZ" | "SZS")) => (s, &["SZS"], "CNY"),
        Some((s, "HSX" | "VN")) => (s, &["HSX"], "VND"),
        Some((s, "HNX")) => (s, &["HNX"], "VND"),
        Some((s, "NAS" | "NASDAQ")) => (s, &["NAS"], "USD"),
        Some((s, "NYS" | "NYSE")) => (s, &["NYS"], "USD"),
        Some((s, "AMX" | "AMEX")) => (s, &["AMX"], "USD"),
        _ if symbol.len() == 6 && symbol.as_bytes()[0].is_ascii_digit() => {
            (symbol, &["KRX"], "KRW")
        }
        _ if symbol.split('.').all(|s| {
            !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphabetic()) && s.len() <= 5
        }) =>
        {
            (symbol, &["NAS", "NYS", "AMX"], "USD")
        }
        _ => return None,
    };
    if exchanges == ["KRX"]
        && !(ticker.len() == 6 && ticker.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return None;
    }
    Some(QuoteTarget {
        symbol: ticker.to_owned(),
        exchanges,
        currency,
    })
}

pub(super) fn is_quote_symbol(symbol: &str) -> bool {
    target(symbol).is_some()
}

impl QuoteTarget {
    pub(super) fn supported_by(&self, provider: &str) -> bool {
        provider != "kiwoom" || self.currency == "KRW"
    }

    async fn quote(
        &self,
        client: &reqwest::Client,
        store: Option<&Store>,
        provider: &str,
        keys: &Fields,
        session: Option<&Session>,
    ) -> Result<f64> {
        let mut last_error = None;
        for &exchange in self.exchanges {
            let domestic = exchange == "KRX";
            let result = match provider {
                "kb" => {
                    let store = store.context("KB 원장이 없습니다")?;
                    store
                        .kb
                        .query(
                            &store.db,
                            Inquiry {
                                kind: "quote".into(),
                                symbol: Some(self.symbol.clone()),
                                exchange: Some(exchange.into()),
                                next_key: None,
                            },
                        )
                        .await
                        .map(|body| {
                            if domestic {
                                number(&body["data"]["now_prc"]).map(f64::abs)
                            } else {
                                let data = &body["data"];
                                let currency = data["dl_crncy"].as_str().unwrap_or("").trim();
                                (currency.is_empty() || currency == self.currency)
                                    .then(|| number(&data["now_prc_p4"]))
                                    .flatten()
                            }
                        })
                }
                "korsec" => {
                    let (url, tr) = if domestic {
                        (
                            "/uapi/domestic-stock/v1/quotations/inquire-price",
                            "FHKST01010100",
                        )
                    } else {
                        ("/uapi/overseas-price/v1/quotations/price", "HHDFS00000300")
                    };
                    let req = client
                        .get(format!("{KIS}{url}"))
                        .header("tr_id", tr)
                        .header("custtype", "P")
                        .header("appkey", &keys["app_key"])
                        .header("appsecret", &keys["app_secret"])
                        .bearer_auth(&session.context("한국투자증권 토큰이 없습니다")?.token);
                    let req = if domestic {
                        req.query(&[
                            ("FID_COND_MRKT_DIV_CODE", "J"),
                            ("FID_INPUT_ISCD", self.symbol.as_str()),
                        ])
                    } else {
                        req.query(&[
                            ("AUTH", ""),
                            ("EXCD", if exchange == "AMX" { "AMS" } else { exchange }),
                            ("SYMB", self.symbol.as_str()),
                        ])
                    };
                    response(req).await.and_then(|data| {
                        ensure!(number(&data["rt_cd"]) == Some(0.0), ApiErrorKind::UpstreamRejected);
                        let field = if domestic { "stck_prpr" } else { "last" };
                        Ok(number(&data["output"][field]))
                    })
                }
                "kiwoom" if domestic => response(
                    client
                        .post(format!("{KIWOOM}/api/dostk/stkinfo"))
                        .header("api-id", "ka10001")
                        .bearer_auth(&session.context("키움증권 토큰이 없습니다")?.token)
                        .json(&json!({"stk_cd": self.symbol})),
                )
                .await
                .and_then(|data| {
                    ensure!(number(&data["return_code"]) == Some(0.0), ApiErrorKind::UpstreamRejected);
                    Ok(number(&data["cur_prc"]).map(f64::abs))
                }),
                _ => break,
            };
            match result {
                Ok(Some(price)) if price > 0.0 => return Ok(price),
                Err(error) => last_error = Some(error),
                _ => {}
            }
        }
        if let Some(error) = last_error {
            return Err(error.context("시세를 확인할 수 없습니다"));
        }
        bail!("시세를 확인할 수 없습니다")
    }
}

pub(super) async fn worker_price(
    provider: &str,
    keys: &Fields,
    session: &Session,
    symbol: &str,
) -> Result<f64> {
    target(symbol)
        .context("종목코드 오류")?
        .quote(&http_client(), None, provider, keys, Some(session))
        .await
}

pub(super) async fn kb_domestic_price(store: &Store, symbol: &str) -> Result<f64> {
    target(symbol)
        .filter(|t| t.currency == "KRW")
        .context("KB 국내 종목코드가 올바르지 않습니다")?
        .quote(&http_client(), Some(store), "kb", &Fields::new(), None)
        .await
}

pub(super) struct QuoteClient<'a> {
    store: &'a Store,
    provider: &'a str,
    keys: Fields,
    session: Option<Session>,
    remote: bool,
    client: reqwest::Client,
}

impl<'a> QuoteClient<'a> {
    pub(super) async fn new(store: &'a Store, provider: &'a str) -> Result<Self> {
        let keys = credentials(store, provider).await?;
        let remote = crate::envelope::enabled() && provider != "kb";
        let session = if provider == "kb" {
            ensure!(
                crate::kb::Kb::status(&store.db).await?["configured"] == true,
                "KB증권 Open API 키를 등록하세요"
            );
            None
        } else {
            ensure!(
                keys.contains_key("app_key") && keys.contains_key("app_secret"),
                "설정에서 App Key와 App Secret을 등록하세요"
            );
            if remote {
                None
            } else {
                Some(quote_session(store, provider, &keys).await?)
            }
        };
        Ok(Self {
            store,
            provider,
            keys,
            session,
            remote,
            client: http_client(),
        })
    }

    pub(super) async fn fetch(&self, target: &QuoteTarget, symbol: &str) -> Result<Price> {
        let result = if self.remote {
            worker::api(
                self.store.db.id,
                self.provider,
                &self.keys,
                "quote",
                json!(symbol),
            )
            .await
            .and_then(|v| number(&v).filter(|n| *n > 0.).context("시세 응답 오류"))
        } else {
            target
                .quote(
                    &self.client,
                    Some(self.store),
                    self.provider,
                    &self.keys,
                    self.session.as_ref(),
                )
                .await
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        Ok(Price {
            value: result?,
            source: self.provider.to_owned(),
        })
    }
}

#[derive(Clone)]
pub(super) struct Price {
    value: f64,
    source: String,
}

pub(super) type Prices = BTreeMap<QuoteTarget, Price>;

pub(super) fn holding_price(prices: &Prices, symbol: &str, currency: &str) -> Option<f64> {
    let target = target(symbol).filter(|target| target.currency == currency)?;
    prices.get(&target).map(|price| price.value)
}

pub(super) fn remember_holding_prices(
    prices: &mut Prices,
    provider: &str,
    holdings: &[crate::xlsx_import::ParsedHolding],
) {
    for holding in holdings {
        if holding.asset_class.as_deref() == Some("cash") || holding.quantity == Some(0.0) {
            continue;
        }
        if let Some(target) = holding.symbol.as_deref().and_then(target)
            && target.currency == holding.currency
            && let Some(value) = holding
                .price
                .filter(|price| price.is_finite() && *price > 0.0)
        {
            prices.entry(target).or_insert_with(|| Price {
                value,
                source: provider.to_owned(),
            });
        }
    }
}

pub(super) struct QuotedStock {
    stock_id: i64,
    pub(super) symbol: String,
    pub(super) target: QuoteTarget,
}

impl QuotedStock {
    fn new(stock_id: i64, symbol: String) -> Option<Self> {
        Some(Self {
            stock_id,
            target: target(&symbol)?,
            symbol,
        })
    }
}

pub(super) async fn pending_quotes(
    store: &Store,
    priced_holding_ids: &HashSet<i64>,
) -> Result<(Vec<QuotedStock>, usize)> {
    let rows = store
        .db
        .conn
        .query_all_raw(store.db.statement(
            "SELECT s.id,s.symbol,h.id FROM portfolio_stocks s
             LEFT JOIN portfolio_holdings h ON h.portfolio_id=s.portfolio_id AND h.stock_id=s.id
             WHERE s.portfolio_id=? AND s.symbol IS NOT NULL AND s.asset_class<>'cash'",
        ))
        .await?;
    let mut targets = BTreeMap::new();
    for row in rows {
        let holding_id: Option<i64> = row.try_get_by_index(2)?;
        if !holding_id.is_some_and(|id| priced_holding_ids.contains(&id)) {
            targets.insert(row.try_get_by_index(0)?, row.try_get_by_index(1)?);
        }
    }
    let count = targets.len();
    let stocks: Vec<_> = targets
        .into_iter()
        .filter_map(|(id, symbol)| QuotedStock::new(id, symbol))
        .collect();
    let invalid = count - stocks.len();
    Ok((stocks, invalid))
}

pub(super) async fn sync_quotes(store: &Store, provider: &str) -> Result<(usize, usize)> {
    let stocks = model::load_stocks(&store.db).await?;
    let client = QuoteClient::new(store, provider).await?;
    let mut prices = Vec::new();
    let mut failed = 0;
    for stock in stocks {
        if stock.asset_class == "cash" {
            continue;
        }
        let Some(symbol) = stock.symbol else { continue };
        let Some(stock) = QuotedStock::new(stock.id, symbol) else {
            failed += 1;
            continue;
        };
        if stock.target.supported_by(provider) {
            match client.fetch(&stock.target, &stock.symbol).await {
                Ok(price) => prices.push((stock, price)),
                Err(_) => failed += 1,
            }
        }
    }
    Ok((save_quotes(store, &prices, &HashSet::new()).await?, failed))
}

pub(super) async fn save_shared_quotes(
    store: &Store,
    stocks: Vec<QuotedStock>,
    prices: &Prices,
    priced_holding_ids: &HashSet<i64>,
) -> Result<usize> {
    let updates: Vec<_> = stocks
        .into_iter()
        .filter_map(|stock| {
            let price = prices.get(&stock.target)?.clone();
            Some((stock, price))
        })
        .collect();
    save_quotes(store, &updates, priced_holding_ids).await
}

async fn save_quotes(
    store: &Store,
    prices: &[(QuotedStock, Price)],
    priced_holding_ids: &HashSet<i64>,
) -> Result<usize> {
    if prices.is_empty() {
        return Ok(0);
    }
    let txn = store.db.begin_write().await?;
    let held = holding::Entity::find()
        .filter(holding::Column::PortfolioId.eq(txn.id))
        .all(&txn.conn)
        .await?;
    let stocks = model::load_stocks(&txn).await?;
    let stamp = ops::now();
    let query = if txn.conn.get_database_backend() == DbBackend::MySql {
        "INSERT INTO stock_quotes (portfolio_id,stock_id,currency,price,source,updated_at) VALUES (?,?,?,?,?,?)
         ON DUPLICATE KEY UPDATE price=VALUES(price),source=VALUES(source),updated_at=VALUES(updated_at)"
    } else {
        "INSERT INTO stock_quotes (portfolio_id,stock_id,currency,price,source,updated_at) VALUES (?,?,?,?,?,?)
         ON CONFLICT(portfolio_id,stock_id,currency) DO UPDATE SET price=excluded.price,source=excluded.source,updated_at=excluded.updated_at"
    };
    let mut count = 0;
    for (stock, quote) in prices {
        let stock_id = stock.stock_id;
        let currency = stock.target.currency;
        let price = quote.value;
        if !stocks.iter().any(|s| {
            s.id == stock_id
                && s.symbol.as_deref() == Some(&stock.symbol)
                && s.asset_class != "cash"
        }) {
            continue;
        }
        txn.conn
            .execute_raw(Statement::from_sql_and_values(
                txn.conn.get_database_backend(),
                query,
                [
                    txn.id.into(),
                    stock_id.into(),
                    currency.into(),
                    price.into(),
                    quote.source.clone().into(),
                    stamp.clone().into(),
                ],
            ))
            .await?;
        count += 1;
        for h in held.iter().filter(|h| {
            h.stock_id == stock_id && h.currency == currency && !priced_holding_ids.contains(&h.id)
        }) {
            let Some(quantity) = h.quantity else { continue };
            let value = quantity * price;
            let basis = h
                .purchase_amount
                .or_else(|| h.cost_basis.map(|p| quantity * p));
            holding::ActiveModel {
                portfolio_id: Set(txn.id),
                id: Set(h.id),
                price: Set(Some(price)),
                market_value: Set(value),
                updated_at: Set(stamp.clone()),
                unrealized_gain: basis.map_or(sea_orm::NotSet, |cost| Set(Some(value - cost))),
                return_rate: basis
                    .filter(|cost| *cost > 0.0)
                    .map_or(sea_orm::NotSet, |cost| {
                        Set(Some((value - cost) / cost * 100.0))
                    }),
                ..Default::default()
            }
            .update(&txn.conn)
            .await?;
        }
    }
    if count > 0 {
        settings::ActiveModel {
            portfolio_id: Set(txn.id),
            valuation_date: Set(Some(kst(Utc::now()).format("%Y-%m-%d").to_string())),
            updated_at: Set(stamp),
            ..Default::default()
        }
        .update(&txn.conn)
        .await?;
    }
    txn.commit().await?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kb_fx_prioritizes_krw_pairs_and_converts_usd_cross_rates() {
        let data = json!({"out2": [
            {"crncy_cd":"USDKRWSMBS", "cls_prc_p4":" 1521.4000"},
            {"crncy_cd":"USDJPYCOMP", "cls_prc_p4":"161.5000"},
            {"crncy_cd":"JPYKRWCOMP", "cls_prc_p4":"9.5140"},
            {"crncy_cd":"EURUSDCOMP", "cls_prc_p4":"1.1467"},
            {"crncy_cd":"USDSGDCOMP", "cls_prc_p4":"1.2917"},
            {"crncy_cd":"USDIDRCOMP", "cls_prc_p4":"17824.5000"},
            {"crncy_cd":"UNRECOGNIZED", "cls_prc_p4":100},
            {"crncy_cd":"USDTHBCOMP", "cls_prc_p4":"0.0000"}
        ]});
        let rates = parse_kb_fx(&data).unwrap();
        assert_eq!(rates.len(), 5);
        assert_eq!(rates["USD"], 1521.4);
        assert_eq!(rates["JPY"], 9.514);
        assert!((rates["EUR"] - 1521.4 * 1.1467).abs() < 1e-9);
        assert!((rates["SGD"] - 1521.4 / 1.2917).abs() < 1e-9);
        assert!((rates["IDR"] - 1521.4 / 17824.5).abs() < 1e-9);

        let without_usd_krw = json!({"out2": &data["out2"].as_array().unwrap()[1..]});
        assert_eq!(parse_kb_fx(&without_usd_krw).unwrap(), BTreeMap::from([("JPY".into(), 9.514)]));
    }

    #[test]
    fn fx_rates_use_one_currency_unit() {
        let data = json!([
            {"result":1,"cur_unit":"USD","deal_bas_r":"1,403.7"},
            {"result":1,"cur_unit":"JPY(100)","deal_bas_r":"954.25"},
            {"result":1,"cur_unit":"KRW","deal_bas_r":"1"}
        ]);
        let rates = parse_exim(&data).unwrap();
        assert_eq!(
            rates,
            BTreeMap::from([("USD".into(), 1403.7), ("JPY".into(), 9.5425)])
        );
        assert!(parse_exim(&json!([{"result":3}])).is_err());

        let spec = serde_json::from_value(json!({
            "url":"https://example.com", "key_header":"x-api-key", "rows":"/data/rows",
            "currency":"/code", "rate":"/mid", "units":{"JPY":100},
            "success":{"pointer":"/status","equals":"ok"}
        }))
        .unwrap();
        let response = json!({"status":"ok","data":{"rows":[{"code":"JPY","mid":"954.25"}]}});
        assert_eq!(parse_hana(&spec, &response).unwrap()["JPY"], 9.5425);
        assert!(parse_hana(&spec, &json!({"status":"error"})).is_err());
    }
}
