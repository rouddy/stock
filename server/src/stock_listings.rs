//! 상장 정보의 변경과 개인 표기를 분리한다. 이력만 남은 코드나 다른 거래소로 추정되는 코드는 검토를 요청한다.
use crate::{
    ops,
    research::canonical_symbol,
    stock_catalog::{Master, exchange_hint, raw_master, sql},
};
use anyhow::Result;
use sea_orm::{ConnectionTrait, DatabaseTransaction, FromQueryResult};
use serde::Serialize;

#[derive(Debug)]
pub struct ListingConflict(pub String);
impl std::fmt::Display for ListingConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ListingConflict {}

#[derive(Serialize, FromQueryResult)]
pub struct Listing {
    pub stock_master_id: Option<i64>,
    pub name: String,
    pub symbol: String,
    pub exchange: Option<String>,
    pub source: String,
    pub verified: bool,
    pub valid_from: Option<String>,
    pub valid_to: Option<String>,
}

pub async fn history(txn: &DatabaseTransaction) -> Result<Vec<Listing>> {
    Ok(Listing::find_by_statement(sql(
        txn,
        "SELECT * FROM stock_listings ORDER BY id DESC",
        [],
    ))
    .all(txn)
    .await?)
}

pub async fn backfill(txn: &DatabaseTransaction) -> Result<()> {
    let rows = txn
        .query_all_raw(sql(
            txn,
            "SELECT m.id FROM stock_master m
        LEFT JOIN stock_listings l ON m.id=l.active_master_id WHERE l.id IS NULL ORDER BY m.id",
            [],
        ))
        .await?;
    for row in rows {
        start(txn, row.try_get("", "id")?, "migration").await?;
    }
    Ok(())
}

pub async fn start(txn: &DatabaseTransaction, id: i64, source: &str) -> Result<()> {
    let row = txn
        .query_one_raw(sql(
            txn,
            "SELECT symbol FROM stock_master WHERE id=?",
            [id.into()],
        ))
        .await?
        .ok_or_else(|| anyhow::anyhow!("공통 종목이 없습니다"))?;
    let key = canonical_symbol(&row.try_get::<String>("", "symbol")?);
    let verified = matches!(source, "broker" | "naver" | "admin");
    let from = (source != "migration").then(ops::now);
    txn.execute_raw(sql(txn,
        "INSERT INTO stock_listings(stock_master_id,active_master_id,name,symbol,code_key,exchange,source,verified,valid_from)
         SELECT id,id,name,symbol,?,exchange,?,?,? FROM stock_master WHERE id=?",
        [key.into(),source.into(),verified.into(),from.into(),id.into()])).await?;
    Ok(())
}

pub async fn close(txn: &DatabaseTransaction, id: i64) -> Result<()> {
    txn.execute_raw(sql(
        txn,
        "UPDATE stock_listings SET active_master_id=NULL,valid_to=? WHERE active_master_id=?",
        [ops::now().into(), id.into()],
    ))
    .await?;
    Ok(())
}

/// 표준명과 표기가 같아 원본 행이 없었던 원장도 이전 이름으로 다시 가져올 수 있게 한다.
pub async fn preserve_names(txn: &DatabaseTransaction, id: i64, old: &str) -> Result<()> {
    txn.execute_raw(sql(txn,"UPDATE portfolio_stock_sources SET original_name=?
        WHERE original_name IS NULL AND EXISTS (SELECT 1 FROM portfolio_stocks p
            WHERE p.portfolio_id=portfolio_stock_sources.portfolio_id AND p.id=portfolio_stock_sources.stock_id
            AND p.stock_master_id=?)",[old.into(),id.into()])).await?;
    txn.execute_raw(sql(txn,"INSERT INTO portfolio_stock_sources(portfolio_id,stock_id,original_name)
        SELECT p.portfolio_id,p.id,? FROM portfolio_stocks p LEFT JOIN portfolio_stock_sources s
        ON p.portfolio_id=s.portfolio_id AND s.stock_id=p.id WHERE p.stock_master_id=? AND s.stock_id IS NULL",
        [old.into(),id.into()])).await?;
    Ok(())
}

fn venue(text: &str) -> Option<&'static str> {
    match text.trim().to_ascii_uppercase().as_str() {
        "KOSPI" | "코스피" | "KS" => Some("KOSPI"),
        "KOSDAQ" | "코스닥" | "KQ" => Some("KOSDAQ"),
        "NASDAQ" | "NAS" | "나스닥" => Some("NASDAQ"),
        "NYSE" | "NYS" | "뉴욕" | "뉴욕증권거래소" => Some("NYSE"),
        "AMEX" | "AMX" | "아멕스" => Some("AMEX"),
        "TSE" | "TOKYO" | "도쿄" => Some("TSE"),
        "HKEX" | "HONG_KONG" | "홍콩" => Some("HKEX"),
        "SSE" | "SHANGHAI" | "상하이" => Some("SSE"),
        "SZSE" | "SHENZHEN" | "선전" => Some("SZSE"),
        _ => None,
    }
}

pub fn different_market(a: Option<&str>, b: Option<&str>) -> bool {
    matches!((a.and_then(venue), b.and_then(venue)),(Some(left),Some(right)) if left!=right)
}

/// 날짜는 이 시스템에서 관측한 변경 시각이다. 외부 상장의 실제 효력일로 단정하지 않는다.
pub async fn conflict(
    txn: &DatabaseTransaction,
    symbol: &str,
    exchange: Option<&str>,
    file: bool,
) -> Result<Option<String>> {
    check_listing(txn, symbol, exchange, file, None).await
}

/// 별칭과 사전에서 찾은 티커는 거래소와 보유 통화도 대조한다.
/// 해외 주식의 평가액을 원화로 내보내는 파일은 통화만으로 판정하지 않는다.
pub async fn automatic_conflict(
    txn: &DatabaseTransaction,
    symbol: &str,
    currency: &str,
) -> Result<Option<String>> {
    check_listing(txn, symbol, exchange_hint(symbol), true, Some(currency)).await
}

async fn check_listing(
    txn: &DatabaseTransaction,
    symbol: &str,
    exchange: Option<&str>,
    file: bool,
    currency: Option<&str>,
) -> Result<Option<String>> {
    let key = canonical_symbol(symbol);
    let rows = Listing::find_by_statement(sql(
        txn,
        "SELECT * FROM stock_listings WHERE code_key=?",
        [key.as_str().into()],
    ))
    .all(txn)
    .await?;
    if let Some(unit) = currency.filter(|c| *c != "KRW") {
        let market = rows
            .iter()
            .find(|r| r.valid_to.is_none())
            .and_then(|r| r.exchange.as_deref())
            .or(exchange);
        let expected = match market.and_then(venue) {
            Some("KOSPI" | "KOSDAQ") => Some("KRW"),
            Some("NASDAQ" | "NYSE" | "AMEX") => Some("USD"),
            Some("TSE") => Some("JPY"),
            _ => None,
        };
        if expected.is_some_and(|e| e != unit) {
            return Ok(Some(format!(
                "{symbol}의 상장 시장과 잔고 통화({unit})가 다릅니다. 티커를 확인하세요"
            )));
        }
    }
    if rows.is_empty() {
        return Ok(None);
    }
    let active: Vec<_> = rows.iter().filter(|r| r.valid_to.is_none()).collect();
    let current = match active.as_slice() {
        [] => {
            return Ok(Some(format!(
                "{symbol}은 과거 코드입니다. 현재 티커를 확인하세요"
            )));
        }
        [item] => *item,
        _ => {
            return Ok(Some(format!(
                "{symbol}에 여러 상장이 있습니다. 거래소를 확인하세요"
            )));
        }
    };
    if different_market(exchange, current.exchange.as_deref()) {
        return Ok(Some(format!("{symbol}의 거래소가 등록된 시장과 다릅니다")));
    }
    if file
        && rows
            .iter()
            .any(|r| r.stock_master_id != current.stock_master_id)
    {
        return Ok(Some(format!(
            "{symbol}은 재사용된 코드입니다. 상장 종목을 직접 확인하세요"
        )));
    }
    Ok(None)
}

pub async fn register(
    txn: &DatabaseTransaction,
    name: &str,
    symbol: &str,
    exchange: Option<&str>,
    source: &str,
) -> Result<Master> {
    let key = canonical_symbol(symbol);
    let exchange = exchange.or_else(|| exchange_hint(symbol));
    if let Some(reason) = conflict(txn, symbol, exchange, false).await? {
        return Err(ListingConflict(reason).into());
    }
    let mut master = raw_master(txn, name, &key, exchange).await?;
    let current = Listing::find_by_statement(sql(
        txn,
        "SELECT * FROM stock_listings WHERE active_master_id=?",
        [master.id.into()],
    ))
    .one(txn)
    .await?;
    match current {
        None => start(txn, master.id, source).await?,
        Some(old)
            if matches!(old.source.as_str(), "private" | "file")
                && matches!(source, "naver" | "broker") =>
        {
            if master.name != name {
                preserve_names(txn, master.id, &master.name).await?;
            }
            close(txn, master.id).await?;
            txn.execute_raw(sql(
                txn,
                "UPDATE stock_master SET name=?,exchange=COALESCE(?,exchange) WHERE id=?",
                [name.into(), exchange.into(), master.id.into()],
            ))
            .await?;
            master.name = name.to_owned();
            start(txn, master.id, source).await?;
        }
        _ => {}
    }
    Ok(master)
}
