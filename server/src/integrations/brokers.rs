//! 증권사 API에서 조회한 보유종목을 등록된 계좌에 반영한다.
use std::collections::{BTreeMap, HashSet};

use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use serde_json::Value;

use super::{
    Fields, kis, kiwoom, kst, ls,
    market::{
        Prices, holding_price, is_domestic_symbol, is_us_symbol, kb_domestic_price, number,
        remember_holding_prices,
    },
    sealed_credentials, toss,
};
use crate::{
    family::Store,
    kb::Inquiry,
    model,
    xlsx_import::{
        self, BrokerFormat, ImportOptions, ParsedAccountData, ParsedHolding, SnapshotSource,
    },
};

pub(super) fn account_key(value: &str) -> Option<String> {
    let value = value.trim();
    if !value
        .bytes()
        .all(|c| c.is_ascii_digit() || c == b'-' || c == b' ')
    {
        return None;
    }
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    (digits.len() >= 6 && digits.len() <= 24 && digits.bytes().any(|d| d != b'0')).then_some(digits)
}

fn string<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn symbol(code: &str) -> String {
    if code.len() == 12 && code.starts_with("KR7") && code.is_ascii() {
        code[3..9].to_ascii_uppercase()
    } else {
        code.to_ascii_uppercase()
    }
}

// 누락·빈 문자열만 이름으로 대체한다. 형식이 잘못된 응답으로 원장을 교체하지 않는다.
fn optional_code(row: &Value, key: &str) -> Result<Option<String>> {
    ensure!(row[key].is_null() || row[key].is_string(), "종목코드 형식이 올바르지 않습니다");
    Ok(string(row, key).map(symbol))
}

fn position_name(name: Option<&str>, ticker: &Option<String>) -> Result<String> {
    name.or(ticker.as_deref()).map(str::to_owned).context("종목명과 종목코드가 모두 없습니다")
}

// 종목코드가 없는 서로 다른 잔고가 같은 키로 묶이지 않도록 한다.
#[derive(Eq, PartialEq, Ord, PartialOrd, Hash)]
enum PositionKey {
    Ticker(String),
    Name(String),
}

impl PositionKey {
    fn new(ticker: Option<&str>, name: &str) -> Self {
        match ticker {
            Some(code) => Self::Ticker(code.to_owned()),
            None => Self::Name(name.to_ascii_uppercase()),
        }
    }
}

fn currency_name(name: &str) -> Option<&str> {
    match name {
        "미국" | "미국달러" | "미국 달러" | "미국USD" => Some("USD"),
        "일본" | "일본엔" | "일본 엔" | "일본JPY" => Some("JPY"),
        "홍콩" | "홍콩달러" | "홍콩 달러" | "홍콩HKD" => Some("HKD"),
        "중국" | "중국위안" | "중국 위안" | "중국CNY" => Some("CNY"),
        "베트남" | "베트남동" | "베트남 동" | "베트남VND" => Some("VND"),
        name if name.len() == 3 && name.bytes().all(|b| b.is_ascii_alphabetic()) => Some(name),
        _ => None,
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(super) struct Balances {
    pub domestic: Option<Vec<Value>>,
    pub overseas: Option<Vec<Value>>,
}

struct AccountSnapshot {
    provider: &'static str,
    key: String,
    domestic: bool,
    overseas: bool,
    holdings: Vec<ParsedHolding>,
}

async fn apply_account(store: &Store, snapshot: &AccountSnapshot) -> Result<Vec<i64>> {
    let txn = store.db.begin_write().await?;
    let accounts = model::load_accounts(&txn).await?;
    let (companies, missing_account): (&[_], _) = match snapshot.provider {
        "kb" => (
            &["KB증권", "KB Securities"],
            "KB Open API 키에 연결된 계좌를 먼저 원장에 등록하세요",
        ),
        kiwoom::PROVIDER => (
            &["키움증권", "Kiwoom Securities", "Kiwoom Securities OpenAPI"],
            "키움증권 계좌번호 10자리를 원장에 등록하세요",
        ),
        toss::PROVIDER => (
            &["토스증권", "Toss Securities"],
            "토스증권 계좌번호를 원장에 등록하세요",
        ),
        ls::PROVIDER => (
            &[
                "LS증권",
                "LS Securities",
                "이베스트투자증권",
                "eBEST Investment & Securities",
            ],
            "LS증권 계좌번호를 원장에 등록하세요",
        ),
        _ => (
            &[
                "한국투자증권",
                "한국투자",
                "한투",
                "Korea Investment & Securities",
            ],
            "한국투자증권 계좌번호 10자리를 원장에 등록하세요",
        ),
    };
    let mut matches = accounts.iter().filter(|account| {
        companies
            .iter()
            .any(|company| account.company.trim().eq_ignore_ascii_case(company))
            && account_key(&account.account_number).as_deref() == Some(snapshot.key.as_str())
    });
    let account = matches.next().context(missing_account)?;
    ensure!(
        matches.next().is_none(),
        "계좌번호가 중복 등록되어 있습니다"
    );

    let data = ParsedAccountData {
        company: account.company.clone(),
        account_number: account.account_number.clone(),
        account_type: account.account_type,
        holdings: snapshot.holdings.clone(),
    };
    let date = kst(Utc::now()).format("%Y-%m-%d").to_string();
    let result = xlsx_import::apply_snapshot(
        &txn,
        BrokerFormat::Generic,
        vec![data],
        &ImportOptions {
            allow_new_account: false,
            valuation_date: Some(&date),
            ..Default::default()
        },
        SnapshotSource::BrokerApi(snapshot.provider),
        // 조회에 성공한 시장의 주식만 교체한다.
        |old, stock| {
            let covered = if old.currency == "KRW" {
                snapshot.domestic
            } else {
                snapshot.overseas
            };
            covered
                && stock.is_some_and(|stock| {
                    let is_stock = if matches!(
                        snapshot.provider,
                        "kb" | kiwoom::PROVIDER | toss::PROVIDER | ls::PROVIDER
                    ) {
                        stock.asset_class != "cash"
                    } else {
                        stock.asset_class == model::EQUITY
                    };
                    is_stock && match stock.symbol.as_deref() {
                        Some(symbol) => match snapshot.provider {
                            kiwoom::PROVIDER => super::market::is_kiwoom_stock(symbol, &old.currency),
                            toss::PROVIDER | ls::PROVIDER => super::market::is_kr_us_stock(symbol, &old.currency),
                            _ => super::market::is_quote_symbol(symbol),
                        },
                        None => old.api_provider.as_deref() == Some(snapshot.provider)
                            && (!matches!(snapshot.provider, kiwoom::PROVIDER | toss::PROVIDER | ls::PROVIDER)
                                || matches!(old.currency.as_str(), "KRW" | "USD")),
                    }
                })
        },
    )
    .await;
    let result = match result {
        Ok(result) => result,
        Err(e) => {
            txn.rollback().await?;
            return Err(e);
        }
    };
    txn.commit().await?;
    Ok(result.priced_holding_ids)
}

async fn kb_pages(
    store: &Store,
    kind: &str,
    record: &str,
    count: &str,
    account: &str,
) -> Result<Vec<Value>> {
    let mut cursor = None;
    let mut seen = HashSet::new();
    let mut holdings = Vec::new();
    for _ in 0..100 {
        let body = store
            .kb
            .query(
                &store.db,
                Inquiry {
                    kind: kind.into(),
                    next_key: cursor,
                    symbol: None,
                    exchange: None,
                },
            )
            .await?;
        let body = &body["data"];
        if let Some(reported) = string(body, "acnt_no") {
            ensure!(
                account_key(reported).as_deref() == Some(account),
                "KB API 응답 계좌가 연결된 계좌와 일치하지 않습니다"
            );
        }
        let rows = body[record].as_array();
        let record_count = number(&body[count]);
        ensure!(
            rows.is_some() || record_count == Some(0.0),
            "KB 보유종목 목록이 없습니다"
        );
        if let Some(rows) = rows {
            ensure!(
                record_count.is_none_or(|count| count == rows.len() as f64),
                "KB 보유종목 목록이 일부만 반환되었습니다"
            );
            holdings.extend(rows.iter().cloned());
        }
        cursor = string(body, "nxt_key").map(str::to_owned);
        let Some(next) = &cursor else {
            return Ok(holdings);
        };
        ensure!(
            seen.insert(next.clone()),
            "KB 보유종목 페이지가 반복되었습니다"
        );
    }
    bail!("KB 보유종목의 마지막 페이지를 확인할 수 없습니다")
}

fn kb_account(fields: &Fields) -> Result<String> {
    fields
        .get("account_number")
        .and_then(|v| account_key(v))
        .context("보유종목을 조회할 KB 계좌번호를 등록하세요")
}

async fn kb_balances(store: &Store, account: &str) -> Result<(Vec<Value>, Vec<Value>)> {
    let domestic = kb_pages(store, "domestic_balance", "Record1", "grid_cnt1", account).await?;
    let overseas = kb_pages(store, "overseas_balance", "Record2", "grid_cnt2", account).await?;
    Ok((domestic, overseas))
}

async fn kb_holdings(
    store: &Store,
    fields: &Fields,
    prices: Option<&Prices>,
) -> Result<AccountSnapshot> {
    let account = kb_account(fields)?;
    let binding = store
        .kb
        .connection_binding(&store.db)
        .await?
        .context("KB증권 Open API를 먼저 연결하세요")?;
    ensure!(
        fields.get("_binding") == Some(&binding),
        "KB 키에 연결된 계좌번호를 다시 저장하세요"
    );
    let (domestic, overseas) = kb_balances(store, &account).await?;
    let mut holdings = Vec::new();
    for (rows, foreign) in [(&domestic, false), (&overseas, true)] {
        for row in rows {
            let q = number(&row[if foreign { "frgn_hld_q_p6" } else { "gnrl_q" }])
                .filter(|n| *n >= 0.0)
                .context("KB 보유 수량이 올바르지 않습니다")?;
            if q == 0.0 {
                continue;
            }
            let code = optional_code(row, if foreign { "is_cd" } else { "is_no" })?;
            let name = position_name(string(row, "is_nm"), &code)?;
            let (currency, price, cost_basis) = if foreign {
                let currency = string(row, "crncy_clsf_nm")
                    .and_then(currency_name)
                    .context("KB 해외주식의 거래 통화가 없습니다")?;
                let price = number(&row["now_prc_p4"])
                    .filter(|p| *p > 0.0)
                    .context("KB 해외주식의 현재가가 없습니다")?;
                (
                    currency,
                    price,
                    number(&row["byng_avr_prc_p4"]).filter(|p| *p > 0.0),
                )
            } else if let Some(code) = &code {
                let price = match prices.and_then(|prices| holding_price(prices, code, "KRW")) {
                    Some(price) => price,
                    None => kb_domestic_price(store, code).await?,
                };
                ("KRW", price, None)
            } else {
                let price = number(&row["now_prc"]).filter(|p| *p > 0.0)
                    .context("KB 국내주식의 종목코드와 현재가가 모두 없습니다")?;
                ("KRW", price, None)
            };
            holdings.push(ParsedHolding {
                name,
                symbol: code,
                currency: currency.into(),
                quantity: Some(q),
                price: Some(price),
                market_value: q * price,
                cost_basis,
                purchase_amount: cost_basis.map(|p| q * p),
                unrealized_gain: cost_basis.map(|p| q * (price - p)),
                return_rate: None,
                asset_class: None,
                sector_name: None,
                strategy_tags: Vec::new(),
            });
        }
    }
    Ok(AccountSnapshot {
        provider: "kb",
        key: account,
        domestic: true,
        overseas: true,
        holdings,
    })
}

fn account_error(error: &anyhow::Error) -> anyhow::Error {
    if let Some(fx) = error.downcast_ref::<xlsx_import::MissingFxRates>() {
        return anyhow::anyhow!("{fx}");
    }
    let message = error.to_string();
    if message == "계좌번호가 중복 등록되어 있습니다"
        || message == "KB Open API 키에 연결된 계좌를 먼저 원장에 등록하세요"
        || message == "한국투자증권 계좌번호 10자리를 원장에 등록하세요"
        || message == "키움증권 계좌번호 10자리를 원장에 등록하세요"
        || message == "토스증권 계좌번호를 원장에 등록하세요"
        || message == "LS증권 계좌번호를 원장에 등록하세요"
    {
        return anyhow::anyhow!("{message}");
    }
    anyhow::anyhow!("계좌 스냅샷을 원장에 반영할 수 없습니다")
}

pub(super) async fn verify_connection(store: &Store, fields: &Fields) -> Result<()> {
    kb_balances(store, &kb_account(fields)?).await?;
    Ok(())
}

#[derive(Default)]
pub(super) struct SyncResult {
    pub(super) accounts: usize,
    pub(super) errors: Vec<String>,
    pub(super) priced_holding_ids: Vec<i64>,
    pending: Option<AccountSnapshot>,
}

impl SyncResult {
    pub(super) fn pending_currencies(&self) -> impl Iterator<Item = &str> {
        self.pending
            .iter()
            .flat_map(|account| &account.holdings)
            .map(|holding| holding.currency.as_str())
            .filter(|currency| *currency != "KRW")
    }

    pub(super) async fn apply_pending(&mut self, store: &Store) {
        if let Some(account) = self.pending.take() {
            self.record(apply_account(store, &account).await);
        }
    }

    fn record(&mut self, result: Result<Vec<i64>>) {
        match result {
            Ok(ids) => {
                self.accounts += 1;
                self.priced_holding_ids.extend(ids);
            }
            Err(error) => self.errors.push(account_error(&error).to_string()),
        }
    }
}

pub(super) async fn sync(
    store: &Store,
    provider: &str,
    prices: Option<&mut Prices>,
    defer_missing_fx: bool,
) -> Result<SyncResult> {
    let sealed = sealed_credentials(store, provider)
        .await?
        .context("증권사 연동을 먼저 저장하세요")?;
    let fields = store.kb.unpack(store.db.id, provider, &sealed)?;
    if provider == "kb" {
        let account = kb_holdings(store, &fields, prices.as_deref()).await?;
        return Ok(apply_snapshot(store, account, prices, defer_missing_fx).await);
    }
    if provider == toss::PROVIDER {
        let key = toss::account_number(fields.get("account_number").map_or("", String::as_str))?;
        let response = toss::query(
            store,
            &fields,
            toss::Inquiry::Holdings {
                account: key.clone(),
            },
        )
        .await?;
        let snapshot = AccountSnapshot {
            provider: toss::PROVIDER,
            key,
            domestic: true,
            overseas: true,
            holdings: toss_holdings(&response)?,
        };
        return Ok(apply_snapshot(store, snapshot, prices, defer_missing_fx).await);
    }
    let (provider, key, response) = match provider {
        kis::PROVIDER => {
            let account = kis::Account::from_fields(&fields)?;
            let key = account.full_number();
            let response = kis::query(store, &fields, kis::Inquiry::Balances { account }).await?;
            (kis::PROVIDER, key, response)
        }
        kiwoom::PROVIDER => {
            let key =
                kiwoom::account_number(fields.get("account_number").map_or("", String::as_str))?;
            let response = kiwoom::query(
                store,
                &fields,
                kiwoom::Inquiry::Balances {
                    account: key.clone(),
                },
            )
            .await?;
            (kiwoom::PROVIDER, key, response)
        }
        ls::PROVIDER => {
            let key = ls::account_number(fields.get("account_number").map_or("", String::as_str))?;
            let response = ls::query(
                store,
                &fields,
                ls::Inquiry::Balances {
                    account: key.clone(),
                },
            )
            .await?;
            (ls::PROVIDER, key, response)
        }
        _ => bail!("지원하지 않는 증권사입니다"),
    };
    let response: Balances = serde_json::from_value(response)?;
    let mut errors = Vec::new();
    let domestic = checked_rows(provider, response.domestic, false, &mut errors);
    let overseas = checked_rows(provider, response.overseas, true, &mut errors);
    if domestic.is_none() && overseas.is_none() {
        return Ok(SyncResult {
            errors,
            ..Default::default()
        });
    }
    let snapshot = AccountSnapshot {
        provider,
        key,
        domestic: domestic.is_some(),
        overseas: overseas.is_some(),
        holdings: domestic
            .into_iter()
            .flatten()
            .chain(overseas.into_iter().flatten())
            .collect(),
    };
    let mut result = apply_snapshot(store, snapshot, prices, defer_missing_fx).await;
    result.errors.extend(errors);
    Ok(result)
}

fn toss_holdings(data: &Value) -> Result<Vec<ParsedHolding>> {
    let items = data["items"]
        .as_array()
        .context("토스증권 보유종목 목록이 없습니다")?;
    let mut holdings = Vec::new();
    let mut seen = HashSet::new();
    for row in items {
        let currency = match string(row, "marketCountry")
            .context("토스증권 보유종목 시장 정보가 없습니다")?
        {
            "KR" => "KRW",
            "US" => "USD",
            _ => continue,
        };
        ensure!(
            row["currency"] == currency,
            "토스증권 보유종목 거래 통화가 일치하지 않습니다"
        );
        let quantity = number(&row["quantity"])
            .filter(|value| *value >= 0.0)
            .context("토스증권 보유 수량이 올바르지 않습니다")?;
        if quantity == 0.0 {
            continue;
        }
        let code = optional_code(row, "symbol")?;
        let name = position_name(string(row, "name"), &code)?;
        if let Some(code) = &code {
            ensure!(
                toss::is_symbol(code) && (currency != "KRW" || is_domestic_symbol(code)),
                "토스증권 종목코드가 올바르지 않습니다"
            );
        }
        ensure!(
            seen.insert((PositionKey::new(code.as_deref(), &name), currency)),
            "토스증권 잔고에 중복 종목이 있습니다"
        );
        let price = number(&row["lastPrice"])
            .filter(|value| *value >= 0.0)
            .context("토스증권 현재가가 올바르지 않습니다")?;
        let market_value = quantity * price;
        ensure!(
            market_value.is_finite(),
            "토스증권 평가액이 올바르지 않습니다"
        );
        let cost_basis = number(&row["averagePurchasePrice"]).filter(|value| *value >= 0.0);
        let purchase_amount = number(&row["marketValue"]["purchaseAmount"])
            .filter(|value| *value >= 0.0)
            .or_else(|| {
                cost_basis
                    .map(|value| value * quantity)
                    .filter(|value| value.is_finite())
            });
        holdings.push(ParsedHolding {
            name,
            symbol: code,
            currency: currency.into(),
            quantity: Some(quantity),
            price: Some(price),
            market_value,
            cost_basis,
            purchase_amount,
            unrealized_gain: number(&row["profitLoss"]["amount"]),
            return_rate: number(&row["profitLoss"]["rate"])
                .map(|value| value * 100.0)
                .filter(|value| value.is_finite()),
            asset_class: None,
            sector_name: None,
            strategy_tags: Vec::new(),
        });
    }
    Ok(holdings)
}

fn checked_rows(
    provider: &str,
    rows: Option<Vec<Value>>,
    overseas: bool,
    errors: &mut Vec<String>,
) -> Option<Vec<ParsedHolding>> {
    let market = match (provider, overseas) {
        (_, false) => "국내",
        (kiwoom::PROVIDER | ls::PROVIDER, true) => "미국",
        _ => "해외",
    };
    let broker = match provider {
        kiwoom::PROVIDER => "키움증권",
        ls::PROVIDER => "LS증권",
        _ => "한국투자증권",
    };
    let Some(rows) = rows else {
        errors.push(format!("{broker} {market} 잔고를 조회할 수 없습니다"));
        return None;
    };
    let result = match provider {
        kiwoom::PROVIDER => kiwoom_holdings(rows, overseas),
        ls::PROVIDER => ls_holdings(rows, overseas),
        _ => kis_holdings(rows, overseas),
    };
    match result {
        Ok(holdings) => Some(holdings),
        Err(error) => {
            errors.push(format!("{broker} {market} 잔고 · {error}"));
            None
        }
    }
}

struct BalanceFields {
    code: &'static str,
    name: &'static str,
    quantity: &'static str,
    price: &'static str,
    evaluation: &'static str,
    cost: &'static str,
    average: &'static str,
}

fn kiwoom_holdings(rows: Vec<Value>, us: bool) -> Result<Vec<ParsedHolding>> {
    let fields = if us {
        BalanceFields {
            code: "stk_cd",
            name: "frgn_stk_nm",
            quantity: "poss_qty",
            price: "now_pric",
            evaluation: "evlt_amt",
            cost: "frgn_stk_book_amt",
            average: "frgn_stk_book_uv",
        }
    } else {
        BalanceFields {
            code: "stk_cd",
            name: "stk_nm",
            quantity: "rmnd_qty",
            price: "cur_prc",
            evaluation: "evlt_amt",
            cost: "pur_amt",
            average: "pur_pric",
        }
    };
    combined_holdings(rows, &fields, us, |row| {
        string(row, "crnc_code").is_none_or(|code| code == "USD")
    })
}

fn ls_holdings(rows: Vec<Value>, us: bool) -> Result<Vec<ParsedHolding>> {
    let fields = if us {
        BalanceFields {
            code: "ShtnIsuNo",
            name: "JpnMktHanglIsuNm",
            quantity: "AstkBalQty",
            price: "OvrsScrtsCurpri",
            evaluation: "FcurrEvalAmt",
            cost: "FcurrBuyAmt",
            average: "FcstckUprc",
        }
    } else {
        // 매매기준잔고에는 당일 체결 수량이 포함된다.
        BalanceFields {
            code: "IsuNo",
            name: "IsuNm",
            quantity: "BnsBaseBalQty",
            price: "NowPrc",
            evaluation: "BalEvalAmt",
            cost: "PchsAmt",
            average: "AvrUprc",
        }
    };
    combined_holdings(rows, &fields, us, |row| {
        string(row, "CrcyCode") == Some("USD")
    })
}

fn combined_holdings(
    rows: Vec<Value>,
    fields: &BalanceFields,
    us: bool,
    is_usd: impl Fn(&Value) -> bool,
) -> Result<Vec<ParsedHolding>> {
    let currency = if us { "USD" } else { "KRW" };
    struct Position {
        name: String,
        quantity: f64,
        value: f64,
        purchase: Option<f64>,
    }
    let mut positions = BTreeMap::<PositionKey, Position>::new();
    for row in rows {
        let quantity = number(&row[fields.quantity])
            .filter(|qty| *qty >= 0.0)
            .context("보유 수량이 올바르지 않습니다")?;
        if quantity == 0.0 {
            continue;
        }
        let mut ticker = optional_code(&row, fields.code)?;
        if us {
            ensure!(is_usd(&row), "미국주식 거래 통화가 올바르지 않습니다");
            ensure!(ticker.as_deref().is_none_or(is_us_symbol), "미국 종목코드가 올바르지 않습니다");
        } else if let Some(code) = &ticker {
            let domestic = if code.len() == 7 {
                code.strip_prefix(['A', 'J', 'Q']).unwrap_or(code)
            } else {
                code
            };
            ensure!(
                is_domestic_symbol(domestic),
                "국내 종목코드가 올바르지 않습니다"
            );
            ticker = Some(domestic.to_owned());
        }
        let name = position_name(string(&row, fields.name), &ticker)?;
        let value = number(&row[fields.evaluation])
            .filter(|amount| *amount >= 0.0)
            .or_else(|| number(&row[fields.price]).map(|price| price.abs() * quantity))
            .filter(|value| value.is_finite())
            .context("현재가 또는 평가액이 없습니다")?;
        let purchase = number(&row[fields.cost])
            .filter(|cost| *cost > 0.0)
            .or_else(|| number(&row[fields.average]).map(|price| price.abs() * quantity))
            .filter(|cost| cost.is_finite() && *cost > 0.0);
        // 신용·현금 잔고나 일반·소수점 잔고가 종목별 여러 행으로 반환될 수 있다.
        positions
            .entry(PositionKey::new(ticker.as_deref(), &name))
            .and_modify(|position| {
                position.quantity += quantity;
                position.value += value;
                position.purchase = position
                    .purchase
                    .zip(purchase)
                    .map(|(left, right)| left + right);
            })
            .or_insert(Position {
                name,
                quantity,
                value,
                purchase,
            });
    }
    positions
        .into_iter()
        .map(|(key, position)| {
            let price = position.value / position.quantity;
            ensure!(
                position.quantity.is_finite() && position.value.is_finite() && price.is_finite(),
                "합산한 보유 수량 또는 평가액이 올바르지 않습니다"
            );
            let purchase = position.purchase.filter(|cost| cost.is_finite());
            Ok(ParsedHolding {
                name: position.name,
                symbol: match key {
                    PositionKey::Ticker(symbol) => Some(symbol),
                    PositionKey::Name(_) => None,
                },
                currency: currency.into(),
                quantity: Some(position.quantity),
                price: Some(price),
                market_value: position.value,
                cost_basis: purchase
                    .map(|cost| cost / position.quantity)
                    .filter(|basis| basis.is_finite()),
                purchase_amount: purchase,
                unrealized_gain: purchase.map(|cost| position.value - cost),
                return_rate: purchase
                    .map(|cost| (position.value / cost - 1.0) * 100.0)
                    .filter(|rate| rate.is_finite()),
                asset_class: None,
                sector_name: None,
                strategy_tags: Vec::new(),
            })
        })
        .collect()
}

fn kis_holdings(rows: Vec<Value>, overseas: bool) -> Result<Vec<ParsedHolding>> {
    let (quantity_key, price_key, amount_key, average_key, cost_key) = if overseas {
        (
            "cblc_qty13",
            "ovrs_now_pric1",
            "frcr_evlu_amt2",
            "avg_unpr3",
            "frcr_pchs_amt",
        )
    } else {
        ("hldg_qty", "prpr", "evlu_amt", "pchs_avg_pric", "pchs_amt")
    };
    let mut holdings = Vec::new();
    let mut seen = HashSet::new();
    for row in rows {
        let quantity = number(&row[quantity_key])
            .filter(|quantity| *quantity >= 0.0)
            .context("보유 수량이 올바르지 않습니다")?;
        if quantity == 0.0 {
            continue;
        }
        let code = optional_code(&row, "pdno")?;
        let name = position_name(string(&row, "prdt_name").or_else(|| string(&row, "ovrs_item_name")), &code)?;
        let ticker = if overseas && let Some(code) = &code {
            let suffix = match string(&row, "ovrs_excg_cd") {
                Some("SEHK" | "HKS") => Some("HK"),
                Some("SHAA" | "SHS") => Some("SS"),
                Some("SZAA" | "SZS") => Some("SZ"),
                Some("TKSE" | "TSE") => Some("T"),
                Some("HASE" | "HNX") => Some("HNX"),
                Some("VNSE" | "HSX") => Some("HSX"),
                _ => None,
            };
            Some(suffix.map_or_else(|| code.clone(), |suffix| format!("{code}.{suffix}")))
        } else {
            code
        };
        let currency = if overseas {
            crate::ops::normalize_currency(
                string(&row, "buy_crcy_cd").context("거래 통화가 없습니다")?,
            )?
        } else {
            "KRW".into()
        };
        ensure!(
            !overseas || currency != "KRW",
            "해외주식 거래 통화가 올바르지 않습니다"
        );
        ensure!(
            seen.insert((PositionKey::new(ticker.as_deref(), &name), currency.clone())),
            "같은 종목이 잔고에 중복 반환되었습니다"
        );
        let price = number(&row[price_key])
            .filter(|price| *price >= 0.0)
            .or_else(|| {
                number(&row[amount_key])
                    .filter(|amount| *amount >= 0.0)
                    .map(|amount| amount / quantity)
            })
            .filter(|price| price.is_finite())
            .context("현재가 또는 평가액이 없습니다")?;
        let market_value = quantity * price;
        ensure!(market_value.is_finite(), "평가액이 올바르지 않습니다");
        let basis = number(&row[average_key]).filter(|value| *value > 0.0);
        let purchase = number(&row[cost_key])
            .filter(|value| *value > 0.0)
            .or_else(|| basis.map(|value| value * quantity));
        holdings.push(ParsedHolding {
            name,
            symbol: ticker,
            currency,
            quantity: Some(quantity),
            price: Some(price),
            market_value,
            cost_basis: basis,
            purchase_amount: purchase,
            unrealized_gain: purchase.map(|value| market_value - value),
            return_rate: purchase.map(|value| (market_value / value - 1.0) * 100.0),
            asset_class: None,
            sector_name: None,
            strategy_tags: Vec::new(),
        });
    }
    Ok(holdings)
}

async fn apply_snapshot(
    store: &Store,
    account: AccountSnapshot,
    prices: Option<&mut Prices>,
    defer_missing_fx: bool,
) -> SyncResult {
    let mut result = SyncResult::default();
    let applied = apply_account(store, &account).await;
    let deferred = defer_missing_fx
        && applied
            .as_ref()
            .is_err_and(|err| err.is::<xlsx_import::MissingFxRates>());
    if let Some(prices) = prices
        && (applied.is_ok() || deferred)
    {
        remember_holding_prices(prices, account.provider, &account.holdings);
    }
    if deferred {
        result.pending = Some(account);
    } else {
        result.record(applied);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, ops};
    use serde_json::json;

    #[test]
    fn broker_positions_without_codes_require_names_and_keep_distinct_securities() -> Result<()> {
        let rows = kiwoom_holdings(vec![
            json!({"stk_cd":"","frgn_stk_nm":"코히어런트","poss_qty":2,"evlt_amt":200}),
            json!({"frgn_stk_nm":"마벨","poss_qty":3,"evlt_amt":210}),
            json!({"frgn_stk_nm":"코히어런트","poss_qty":1,"evlt_amt":100}),
        ], true)?;
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|h| h.symbol.is_none()));
        assert_eq!(rows.iter().find(|h| h.name == "코히어런트").unwrap().market_value, 300.0);
        assert!(kiwoom_holdings(vec![json!({"stk_cd":"!","frgn_stk_nm":"오류","poss_qty":1,"evlt_amt":100})], true).is_err());
        let ls = ls_holdings(vec![json!({"IsuNm":"미확인","BnsBaseBalQty":1,"BalEvalAmt":500})], false)?;
        assert!(ls[0].symbol.is_none());
        let kis = kis_holdings(vec![json!({"pdno":null,"ovrs_item_name":"미확인","ovrs_excg_cd":"TKSE",
            "cblc_qty13":2,"frcr_evlu_amt2":3000,"buy_crcy_cd":"JPY"})], true)?;
        assert_eq!((kis[0].symbol.as_deref(), kis[0].currency.as_str()), (None, "JPY"));
        assert!(kis_holdings(vec![json!({"hldg_qty":2,"prpr":100})], false).is_err());
        assert!(toss_holdings(&json!({"items":[
            {"currency":"USD","marketCountry":"US","quantity":1,"lastPrice":50}
        ]})).is_err());
        assert!(optional_code(&json!({"is_cd":123}), "is_cd").is_err());
        Ok(())
    }

    #[tokio::test]
    async fn api_snapshot_reuses_linked_file_balance_and_retires_only_its_own_uncoded_rows() -> Result<()> {
        use sea_orm::ConnectionTrait;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("portfolio.db");
        let store = Store::new(db::connect(&path).await?, &path);
        let db = &store.db;
        ops::upsert_accounts(db, vec![ops::AccountInput {
            company: Some("토스증권".into()), account_number: Some("012-34567890".into()),
            account_type: Some("general".into()), ..Default::default()
        }]).await?;
        super::super::market::save_fx(&store, BTreeMap::from([("USD".into(), 1400.0)])).await?;
        ops::upsert_stocks(db, vec![
            ops::StockInput { name: Some("코히어런트".into()), asset_class: Some("equity".into()), ..Default::default() },
            ops::StockInput { name: Some("Coherent".into()), symbol: Some(Some("COHR".into())),
                asset_class: Some("equity".into()), ..Default::default() },
            ops::StockInput { name: Some("파일 전용".into()), asset_class: Some("equity".into()), ..Default::default() },
        ]).await?;
        db.conn.execute_raw(db.statement("UPDATE portfolio_stocks SET parent_id=2 WHERE portfolio_id=? AND id=1")).await?;
        ops::upsert_holdings(db, [1,3].into_iter().map(|id| ops::HoldingInput {
            stock_id: Some(id), account_id: Some(Some(1)), currency: Some("USD".into()),
            market_value: Some(30.0), ..Default::default()
        }).collect()).await?;
        let mut snapshot = AccountSnapshot {
            provider: toss::PROVIDER, key: "01234567890".into(), domestic: false, overseas: true,
            holdings: toss_holdings(&json!({"items":[
                {"symbol":"COHR","name":"코히런트","currency":"USD","marketCountry":"US","quantity":2,"lastPrice":75},
                {"symbol":"","name":"티커 누락","currency":"USD","marketCountry":"US","quantity":1,"lastPrice":40}
            ]}))?,
        };
        for _ in 0..2 {
            apply_account(&store, &snapshot).await?;
            let rows = model::load_holdings(db).await?;
            assert_eq!(rows.len(), 3);
            assert_eq!((rows[0].id, rows[0].stock_id, rows[0].market_value), (1,1,150.0));
            assert_eq!(model::load_snapshot(db).await?.holdings[0].stock_id, 2);
            let unknown = model::load_stock(db, rows[2].stock_id).await?.unwrap();
            assert_eq!((unknown.name.as_str(), unknown.symbol, unknown.parent_id), ("티커 누락", None, None));
        }
        snapshot.holdings.clear();
        apply_account(&store, &snapshot).await?;
        let rows = model::load_holdings(db).await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].stock_id, 3);
        assert_eq!(model::load_stocks(db).await?.len(), 4);
        Ok(())
    }

    #[test]
    fn ls_uses_trade_date_quantities_and_combines_fractional_shares_in_usd() -> Result<()> {
        let domestic = ls_holdings(
            vec![json!({
                "IsuNo":"A005930","IsuNm":"삼성전자","BnsBaseBalQty":1,"BalQty":0,
                "BalEvalAmt":82700,"PchsAmt":60000
            })],
            false,
        )?;
        assert_eq!(domestic[0].symbol.as_deref(), Some("005930"));
        assert_eq!(domestic[0].quantity, Some(1.0));
        assert_eq!(domestic[0].market_value, 82700.0);
        let overseas = ls_holdings(
            vec![
                json!({"CrcyCode":"USD","ShtnIsuNo":"TSLA","AstkBalQty":"2.0","FcurrBuyAmt":"400.00",
                    "FcurrEvalAmt":"500.00","PchsAmt":574000}),
                json!({"CrcyCode":"USD","ShtnIsuNo":"TSLA","AstkBalQty":"0.25","FcurrBuyAmt":"50.00",
                    "OvrsScrtsCurpri":"250.00","PchsAmt":71750}),
            ],
            true,
        )?;
        assert_eq!(overseas.len(), 1);
        assert_eq!(overseas[0].currency, "USD");
        assert_eq!(overseas[0].quantity, Some(2.25));
        assert_eq!(overseas[0].market_value, 562.5);
        assert_eq!(overseas[0].purchase_amount, Some(450.0));
        Ok(())
    }

    #[tokio::test]
    async fn toss_snapshot_preserves_cash_and_foreign_positions_outside_the_api() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("integration.db");
        let store = Store::new(db::connect(&path).await?, &path);
        ops::upsert_accounts(
            &store.db,
            vec![ops::AccountInput {
                company: Some("토스증권".into()),
                account_number: Some("012-34567890".into()),
                account_type: Some("general".into()),
                ..Default::default()
            }],
        )
        .await?;
        super::super::market::save_fx(
            &store,
            BTreeMap::from([("USD".into(), 1400.0), ("JPY".into(), 9.0)]),
        )
        .await?;
        let mut holdings = toss_holdings(&json!({"items":[
            {"symbol":"005930","name":"삼성전자","marketCountry":"KR","currency":"KRW","quantity":"2","lastPrice":"75000"},
            {"symbol":"AAPL","name":"애플","marketCountry":"US","currency":"USD","quantity":"0.5","lastPrice":"220",
             "averagePurchasePrice":"200","marketValue":{"purchaseAmount":"100"},"profitLoss":{"amount":"10","rate":"0.10"}}
        ]}))?;
        assert_eq!(holdings[1].quantity, Some(0.5));
        assert_eq!(holdings[1].market_value, 110.0);
        assert_eq!(holdings[1].return_rate, Some(10.0));
        holdings.push(ParsedHolding {
            name: "닌텐도".into(),
            symbol: Some("7974.T".into()),
            currency: "JPY".into(),
            ..holdings[1].clone()
        });
        holdings.push(ParsedHolding {
            name: "예수금".into(),
            symbol: None,
            asset_class: Some("cash".into()),
            ..holdings[1].clone()
        });
        let mut snapshot = AccountSnapshot {
            provider: toss::PROVIDER,
            key: "01234567890".into(),
            domestic: true,
            overseas: true,
            holdings,
        };
        apply_account(&store, &snapshot).await?;
        assert_eq!(model::load_holdings(&store.db).await?.len(), 4);
        assert!(toss_holdings(&json!({"items":null})).is_err());
        snapshot.holdings = toss_holdings(&json!({"items":[]}))?;
        apply_account(&store, &snapshot).await?;
        let holdings = model::load_holdings(&store.db).await?;
        let stocks = model::load_stocks(&store.db).await?;
        assert_eq!(holdings.len(), 2);
        assert!(holdings.iter().any(|holding| holding.currency == "JPY"));
        assert!(holdings.iter().any(|holding| {
            stocks
                .iter()
                .any(|stock| stock.id == holding.stock_id && stock.asset_class == "cash")
        }));
        Ok(())
    }

    #[tokio::test]
    async fn kiwoom_combines_lots_and_replaces_only_covered_markets() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("integration.db");
        let store = Store::new(db::connect(&path).await?, &path);
        ops::upsert_accounts(
            &store.db,
            vec![ops::AccountInput {
                company: Some("키움증권".into()),
                account_number: Some("0123-456701".into()),
                account_type: Some("general".into()),
                ..Default::default()
            }],
        )
        .await?;
        super::super::market::save_fx(
            &store,
            BTreeMap::from([("USD".into(), 1400.0), ("JPY".into(), 9.0)]),
        )
        .await?;
        let domestic = kiwoom_holdings(
            vec![
                json!({"stk_cd":"A005930","stk_nm":"삼성전자","rmnd_qty":"0002","cur_prc":"-60000","pur_amt":"100000"}),
                json!({"stk_cd":"A005930","stk_nm":"삼성전자","rmnd_qty":"0003","evlt_amt":"195000","pur_pric":"55000"}),
            ],
            false,
        )?;
        assert_eq!(domestic.len(), 1);
        assert_eq!(domestic[0].symbol.as_deref(), Some("005930"));
        assert_eq!(domestic[0].quantity, Some(5.0));
        assert_eq!(domestic[0].price, Some(63_000.0));
        assert_eq!(domestic[0].cost_basis, Some(53_000.0));
        assert_eq!(domestic[0].unrealized_gain, Some(50_000.0));
        let us = kiwoom_holdings(
            vec![
                json!({"stk_cd":"AAPL","crnc_code":"USD","qty":"0","poss_qty":"0.25","now_pric":"-180.00","frgn_stk_book_amt":"40.12"}),
            ],
            true,
        )?;
        assert_eq!(us[0].quantity, Some(0.25));
        assert_eq!(us[0].market_value, 45.0);

        let mut holdings: Vec<_> = domestic.into_iter().chain(us).collect();
        holdings.push(ParsedHolding {
            name: "닌텐도".into(),
            symbol: Some("7974.T".into()),
            currency: "JPY".into(),
            ..holdings[0].clone()
        });
        holdings.push(ParsedHolding {
            name: "예수금".into(),
            symbol: None,
            currency: "USD".into(),
            asset_class: Some("cash".into()),
            ..holdings[1].clone()
        });
        let mut snapshot = AccountSnapshot {
            provider: kiwoom::PROVIDER,
            key: "0123456701".into(),
            domestic: true,
            overseas: true,
            holdings,
        };
        apply_account(&store, &snapshot).await?;
        assert_eq!(model::load_holdings(&store.db).await?.len(), 4);

        snapshot.domestic = false;
        snapshot.holdings.clear();
        apply_account(&store, &snapshot).await?;
        let rows = model::load_holdings(&store.db).await?;
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().any(|row| row.currency == "KRW"));
        assert!(rows.iter().any(|row| row.currency == "JPY"));
        let stocks = model::load_stocks(&store.db).await?;
        let usd = rows
            .iter()
            .filter(|row| row.currency == "USD")
            .collect::<Vec<_>>();
        assert_eq!(usd.len(), 1);
        assert!(
            stocks
                .iter()
                .any(|stock| stock.id == usd[0].stock_id && stock.asset_class == "cash")
        );
        Ok(())
    }

    #[tokio::test]
    async fn kis_snapshot_preserves_holdings_in_the_unavailable_market() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("integration.db");
        let store = Store::new(db::connect(&path).await?, &path);
        ops::upsert_accounts(
            &store.db,
            vec![ops::AccountInput {
                company: Some("한국투자증권".into()),
                account_number: Some("12345678-01".into()),
                account_type: Some("general".into()),
                ..Default::default()
            }],
        )
        .await?;
        super::super::market::save_fx(&store, BTreeMap::from([("USD".into(), 1400.0)])).await?;
        let domestic = kis_holdings(
            vec![serde_json::json!({
                "pdno":"005930","prdt_name":"삼성전자","hldg_qty":"2","prpr":"60000","pchs_amt":"110000"
            })],
            false,
        )?;
        let overseas = kis_holdings(
            vec![serde_json::json!({
                "pdno":"AAPL","buy_crcy_cd":"USD","ovrs_excg_cd":"NASD","cblc_qty13":"0.25",
                "ovrs_now_pric1":"180","frcr_pchs_amt":"40"
            })],
            true,
        )?;
        assert_eq!(overseas[0].quantity, Some(0.25));
        assert_eq!(overseas[0].market_value, 45.0);
        let mut snapshot = AccountSnapshot {
            provider: kis::PROVIDER,
            key: "1234567801".into(),
            domestic: true,
            overseas: true,
            holdings: domestic.into_iter().chain(overseas).collect(),
        };
        assert_eq!(apply_account(&store, &snapshot).await?.len(), 2);
        snapshot.holdings.clear();
        snapshot.overseas = false;
        apply_account(&store, &snapshot).await?;
        let rows = model::load_holdings(&store.db).await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].currency, "USD");
        assert_eq!(rows[0].market_value, 45.0);
        Ok(())
    }

    #[tokio::test]
    async fn account_waits_for_missing_fx_without_refetching() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("integration.db");
        let store = Store::new(db::connect(&path).await.unwrap(), &path);
        let account = AccountSnapshot {
            provider: "kb",
            key: "111111".into(),
            domestic: true,
            overseas: true,
            holdings: vec![ParsedHolding {
                name: "NVIDIA".into(),
                symbol: Some("NVDA".into()),
                currency: "USD".into(),
                quantity: Some(2.0),
                price: Some(100.0),
                market_value: 200.0,
                cost_basis: None,
                purchase_amount: None,
                unrealized_gain: None,
                return_rate: None,
                asset_class: None,
                sector_name: None,
                strategy_tags: Vec::new(),
            }],
        };
        assert!(
            apply_account(&store, &account)
                .await
                .unwrap_err()
                .to_string()
                .contains("먼저 원장에 등록")
        );
        ops::upsert_accounts(
            &store.db,
            vec![ops::AccountInput {
                company: Some("KB증권".into()),
                account_number: Some("111-111".into()),
                account_type: Some("general".into()),
                ..Default::default()
            }],
        )
        .await
        .unwrap();

        let mut prices = Prices::new();
        let mut result = apply_snapshot(&store, account, Some(&mut prices), true).await;
        assert_eq!(result.accounts, 0);
        assert!(result.errors.is_empty());
        assert!(result.priced_holding_ids.is_empty());
        assert_eq!(result.pending_currencies().collect::<Vec<_>>(), ["USD"]);
        assert!(model::load_holdings(&store.db).await.unwrap().is_empty());
        assert_eq!(holding_price(&prices, "NVDA", "USD"), Some(100.0));

        super::super::market::save_fx(&store, BTreeMap::from([("USD".into(), 1400.0)]))
            .await
            .unwrap();
        result.apply_pending(&store).await;
        assert_eq!(result.accounts, 1);
        assert!(result.errors.is_empty());
        let holdings = model::load_holdings(&store.db).await.unwrap();
        assert_eq!(result.priced_holding_ids, [holdings[0].id]);
        assert_eq!(holdings[0].price, Some(100.0));
        assert_eq!(holdings[0].market_value, 200.0);
    }
}
