//! KB증권 보유종목 조회를 등록된 계좌에 반영한다.
use std::collections::HashSet;

use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use serde_json::Value;

use super::{
    Fields, kst,
    market::{Prices, holding_price, kb_domestic_price, number, remember_holding_prices},
    sealed_credentials,
};
use crate::{
    family::Store,
    kb::Inquiry,
    model,
    xlsx_import::{
        self, BrokerFormat, ImportOptions, ParsedAccountData, ParsedHolding, SnapshotTime,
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

struct AccountSnapshot {
    key: String,
    holdings: Vec<ParsedHolding>,
}

async fn apply_account(store: &Store, snapshot: &AccountSnapshot) -> Result<Vec<i64>> {
    let txn = store.db.begin_write().await?;
    let accounts = model::load_accounts(&txn).await?;
    let mut matches = accounts.iter().filter(|account| {
        ["KB증권", "KB Securities"]
            .iter()
            .any(|company| account.company.trim().eq_ignore_ascii_case(company))
            && account_key(&account.account_number).as_deref() == Some(snapshot.key.as_str())
    });
    let account = matches
        .next()
        .context("KB Open API 키에 연결된 계좌를 먼저 원장에 등록하세요")?;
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
        SnapshotTime::AtApply,
        // KB API는 예수금과 별도 금융상품을 포함한 계좌 전체를 반환하지 않는다.
        |_, stock| {
            stock.is_some_and(|stock| {
                stock.asset_class != "cash"
                    && stock
                        .symbol
                        .as_deref()
                        .is_some_and(super::market::is_quote_symbol)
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
            let code = symbol(
                string(row, if foreign { "is_cd" } else { "is_no" })
                    .context("KB 종목코드가 없습니다")?,
            );
            let name = string(row, "is_nm").unwrap_or(&code).to_owned();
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
            } else {
                let price = match prices.and_then(|prices| holding_price(prices, &code, "KRW")) {
                    Some(price) => price,
                    None => kb_domestic_price(store, &code).await?,
                };
                ("KRW", price, None)
            };
            holdings.push(ParsedHolding {
                name,
                symbol: Some(code),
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
        key: account,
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
    prices: Option<&mut Prices>,
    defer_missing_fx: bool,
) -> Result<SyncResult> {
    let sealed = sealed_credentials(store, "kb")
        .await?
        .context("KB증권 연동을 먼저 저장하세요")?;
    let fields = store.kb.unpack(store.db.id, "kb", &sealed)?;
    let account = kb_holdings(store, &fields, prices.as_deref()).await?;
    Ok(apply_snapshot(store, account, prices, defer_missing_fx).await)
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
        remember_holding_prices(prices, &account.holdings);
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
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn account_waits_for_missing_fx_without_refetching() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("integration.db");
        let store = Store::new(db::connect(&path).await.unwrap(), &path);
        let account = AccountSnapshot {
            key: "111111".into(),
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
