//! 데이터 변경 작업 (SeaORM). MCP 도구·REST API·시드가 같은 함수를 사용한다.
//!
//! 모든 쓰기 작업은 하나의 트랜잭션으로 실행되어, 중간에 오류가 나면 전체가 롤백된다
//! (커밋 전에 DatabaseTransaction이 drop되면 롤백).

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail};
use async_graphql::SimpleObject;
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter, QueryOrder, Statement,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::portfolio_db::{LocalId, PortfolioDb};
use crate::stock_catalog;
use crate::entity::{
    account, asset_class, fx_rate, holding, sector, sector_change, sector_group, sector_group_member, settings, stock,
    stock_sector_allocation,
};
use crate::model::{
    self, Account, AccountType, AssetClass, EQUITY, FxRate, Holding, Sector, SectorAllocation,
    SectorAllocationChange, SectorGroup, SectorWeights, Settings, Stock,
};

/// 필드 없음 → None, null → Some(None), 값 → Some(Some(v))
pub fn nullable<'de, T, D>(d: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// SQLite datetime('now')와 같은 UTC 형식
pub fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

// ───────────────────────── 검증 도우미 ─────────────────────────

fn check_weight(field: &str, v: f64) -> Result<f64> {
    if !v.is_finite() || !(0.0..=100.0).contains(&v) {
        bail!("{field}는 0~100 사이의 % 값이어야 합니다 (입력: {v})");
    }
    Ok(v)
}

fn check_non_negative(field: &str, v: f64) -> Result<f64> {
    if !v.is_finite() || v < 0.0 {
        bail!("{field}는 0 이상의 숫자여야 합니다 (입력: {v})");
    }
    Ok(v)
}

pub fn check_date(field: &str, s: &str) -> Result<String> {
    let s = s.trim();
    if chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_err() || s.len() != 10 {
        bail!("{field}는 YYYY-MM-DD 형식이어야 합니다 (입력: {s})");
    }
    Ok(s.to_string())
}

pub(crate) fn normalize_currency(c: &str) -> Result<String> {
    let c = c.trim().to_ascii_uppercase();
    if c.len() != 3 || !c.chars().all(|ch| ch.is_ascii_alphabetic()) {
        bail!("통화 코드는 USD, JPY 같은 3자리 영문이어야 합니다 (입력: {c})");
    }
    Ok(c)
}

fn normalize_tags(tags: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim().to_string();
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
    }
    out
}

fn non_empty(field: &str, s: &str) -> Result<String> {
    let s = s.trim();
    if s.is_empty() {
        bail!("{field}는 비어 있을 수 없습니다");
    }
    Ok(s.to_string())
}

fn opt_text(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

async fn find_sector<C: ConnectionTrait>(db: &PortfolioDb<C>, name: &str) -> Result<Option<Sector>> {
    Ok(model::load_sectors(db).await?.into_iter().find(|s| s.name.eq_ignore_ascii_case(name.trim())))
}

async fn require_sector<C: ConnectionTrait>(db: &PortfolioDb<C>, name: &str) -> Result<Sector> {
    let sectors = model::load_sectors(db).await?;
    sector_by_name(&sectors, name).cloned()
}

fn sector_by_name<'a>(sectors: &'a [Sector], name: &str) -> Result<&'a Sector> {
    sectors.iter().find(|s| s.name.eq_ignore_ascii_case(name.trim())).ok_or_else(|| {
        anyhow!(
            "존재하지 않는 섹터 '{name}'. 사용 가능한 섹터: {}",
            sectors.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
        )
    })
}

#[derive(Debug, Serialize)]
pub struct WriteResult {
    pub ids: Vec<i64>,
    pub warnings: Vec<String>,
}

// ───────────────────────── 종목 (stocks: 모니터링 · 분류 · 목표) ─────────────────────────

fn resolve_sector_weights(
    asset_class: &str,
    legacy_sector: Option<Option<String>>,
    allocations: Option<Option<Vec<SectorAllocation>>>,
    current: &SectorWeights,
    sectors: &[Sector],
) -> Result<SectorWeights> {
    let inputs = match (legacy_sector, allocations) {
        (Some(_), Some(_)) => bail!("sector와 sector_allocations는 함께 지정할 수 없습니다"),
        (_, Some(allocations)) => allocations.unwrap_or_default(),
        (Some(sector), _) => opt_text(sector).into_iter().map(|sector| SectorAllocation { sector, weight: 100.0 }).collect(),
        (None, None) if asset_class == EQUITY => return Ok(current.clone()),
        (None, None) => return Ok(SectorWeights::new()),
    };
    if asset_class != EQUITY && !inputs.is_empty() {
        bail!("섹터 비중은 asset_class가 equity인 종목에만 지정할 수 있습니다");
    }
    let mut weights = SectorWeights::new();
    for input in inputs {
        let sector = sector_by_name(sectors, &input.sector)?;
        let weight = check_weight("sector_allocations.weight", input.weight)?;
        if weight == 0.0 {
            bail!("섹터 '{}'의 비중은 0%보다 커야 합니다", sector.name);
        }
        if weights.insert(sector.id, weight).is_some() {
            bail!("섹터 '{}'의 비중이 중복 지정되었습니다", sector.name);
        }
    }
    let total: f64 = weights.values().sum();
    if total > 100.0 + model::SECTOR_WEIGHT_EPSILON {
        bail!("섹터 비중 합계는 100% 이하여야 합니다 (입력: {total}%)");
    }
    Ok(weights)
}

fn warn_unclassified(name: &str, asset_class: &str, weights: &SectorWeights, warnings: &mut Vec<String>) {
    let remaining = model::unclassified_sector_weight(weights);
    if asset_class == EQUITY && remaining > 0.0 {
        warnings.push(format!("{name}: 섹터 비중 {remaining:.4}%가 '미분류'로 집계됩니다"));
    }
}

pub(crate) async fn replace_stock_sectors(
    db: &PortfolioDb<DatabaseTransaction>,
    stock_id: i64,
    weights: &SectorWeights,
) -> Result<()> {
    stock_sector_allocation::Entity::delete_many()
        .filter(stock_sector_allocation::Column::PortfolioId.eq(db.id))
        .filter(stock_sector_allocation::Column::StockId.eq(stock_id))
        .exec(&db.conn)
        .await?;
    if !weights.is_empty() {
        stock_sector_allocation::Entity::insert_many(weights.iter().map(|(&sector_id, &weight)| {
            stock_sector_allocation::ActiveModel {
                portfolio_id: Set(db.id),
                stock_id: Set(stock_id),
                sector_id: Set(sector_id),
                weight: Set(weight),
            }
        }))
        .exec(&db.conn)
        .await?;
    }
    Ok(())
}

async fn change_stock_sectors(
    db: &PortfolioDb<DatabaseTransaction>,
    old: &Stock,
    name: &str,
    weights: &SectorWeights,
    sectors: &[Sector],
    reason: Option<String>,
    ts: &str,
) -> Result<()> {
    if old.sector_weights == *weights {
        return Ok(());
    }
    let reason = opt_text(reason).context("기존 종목의 섹터 비중을 바꾸려면 sector_change_reason(변경 사유)이 필요합니다")?;
    let details = SectorAllocationChange {
        from: model::named_sector_allocations(&old.sector_weights, sectors),
        to: model::named_sector_allocations(weights, sectors),
    };
    sector_change::ActiveModel {
        portfolio_id: Set(db.id),
        id: Set(db.next_id(LocalId::SectorChange).await?),
        stock_id: Set(old.id),
        stock_name: Set(name.to_owned()),
        from_sector: Set(details.from.first().map(|a| a.sector.clone())),
        to_sector: Set(details.to.first().map(|a| a.sector.clone())),
        allocation_details: Set(Some(serde_json::to_string(&details)?)),
        reason: Set(reason),
        changed_at: Set(ts.to_owned()),
    }
    .insert(&db.conn)
    .await?;
    replace_stock_sectors(db, old.id, weights).await
}

#[derive(Debug, Default, Deserialize)]
pub struct StockInput {
    pub id: Option<i64>,
    pub name: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub symbol: Option<Option<String>>,
    pub asset_class: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub sector: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub sector_allocations: Option<Option<Vec<SectorAllocation>>>,
    #[serde(default, deserialize_with = "nullable")]
    pub target_weight: Option<Option<f64>>,
    pub exposures: Option<Vec<String>>,
    pub strategy_tags: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub note: Option<Option<String>>,
    pub sector_change_reason: Option<String>,
}

pub async fn upsert_stocks(db: &PortfolioDb, items: Vec<StockInput>) -> Result<WriteResult> {
    write_stocks(db,items,false).await
}

pub async fn write_stocks(db:&PortfolioDb,items:Vec<StockInput>,create_only:bool)->Result<WriteResult> {
    if items.is_empty() {
        bail!("stocks 배열이 비어 있습니다");
    }
    let txn = db.begin_write().await?;
    let mut ids = Vec::new();
    let mut warnings = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let label = item
            .name
            .clone()
            .or_else(|| item.symbol.as_ref().and_then(|s| s.clone()))
            .or_else(|| item.id.map(|id| format!("id={id}")))
            .unwrap_or_default();
        if create_only {
            let existing = model::load_stocks(&txn).await?;
            let symbol = item.symbol.as_ref().and_then(|s|s.as_deref()).map(str::trim).filter(|s|!s.is_empty());
            let name = item.name.as_deref().unwrap_or_default().trim();
            if item.id.is_some() || symbol.is_some_and(|code| Stock::by_symbol(&existing, code).is_some()) ||
                existing.iter().any(|s| s.name.eq_ignore_ascii_case(name) && (symbol.is_none() || s.symbol.is_none())) {
                bail!("이미 원장에 있는 종목입니다. 종목 관리에서 원본을 확인하세요");
            }
        }
        let id = upsert_stock_in_txn(&txn, item, &mut warnings)
            .await
            .with_context(|| format!("stocks[{idx}] ({label}) 처리 실패"))?;
        ids.push(id);
    }
    txn.commit().await?;
    Ok(WriteResult { ids, warnings })
}

pub(crate) async fn upsert_stock_in_txn(db: &PortfolioDb<DatabaseTransaction>, input: StockInput, warnings: &mut Vec<String>) -> Result<i64> {
    let all_stocks = model::load_stocks(db).await?;
    let req_symbol = input
        .symbol
        .as_ref()
        .map(|opt| opt_text(opt.clone()).map(|s| s.to_ascii_uppercase()));
    let req_name = input.name.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let existing = match input.id {
        Some(id) => Some(
            all_stocks
                .iter()
                .find(|s| s.id == id)
                .cloned()
                .ok_or_else(|| anyhow!("id={id} 종목이 없습니다"))?,
        ),
        None => {
            if let Some(Some(sym)) = &req_symbol {
                Stock::by_symbol(&all_stocks, sym)
                    .or_else(|| {
                        req_name.and_then(|n| {
                            all_stocks
                                .iter()
                                .find(|s| s.symbol.is_none() && s.parent_id.is_none() && s.name.eq_ignore_ascii_case(n))
                        })
                    })
                    .cloned()
            } else if let Some(n) = req_name {
                // symbol을 지정하지 않은 경우 이름 일치로 기존 종목을 찾는다 (symbol 없는 행 우선)
                let no_sym = all_stocks.iter().find(|s| s.symbol.is_none() && s.name.eq_ignore_ascii_case(n));
                if let Some(found) = no_sym {
                    Some(found.clone())
                } else {
                    let by_name: Vec<&Stock> = all_stocks.iter().filter(|s| s.name.eq_ignore_ascii_case(n)).collect();
                    (by_name.len() == 1).then(|| by_name[0].clone())
                }
            } else {
                None
            }
        }
    };

    let mut s = existing.clone().unwrap_or(Stock {
        family_only: false,
        id: 0,
        name: String::new(),
        symbol: None,
        parent_id: None,
        display_name: None,
        asset_class: String::new(),
        sector_weights: SectorWeights::new(),
        target_weight: None,
        exposures: Vec::new(),
        strategy_tags: Vec::new(),
        note: None,
        updated_at: String::new(),
    });

    if let Some(parent) = s.parent_id {
        bail!("대표 종목(id={parent})에 연결된 원본입니다. 대표 종목에서 수정하세요");
    }
    if let Some(name) = &input.name {
        s.name = non_empty("name", name)?;
    }
    if s.name.is_empty() {
        bail!("새 종목에는 name이 필요합니다");
    }
    if let Some(sym) = req_symbol {
        if sym != s.symbol && all_stocks.iter().any(|other| other.parent_id == Some(s.id)) {
            bail!("연결된 원본이 있는 대표 종목입니다. 종목 관리에서 티커를 수정하세요");
        }
        s.symbol = sym;
        if s.symbol.is_none() {
            s.display_name = None;
        }
    }

    // 중복 검사 (다른 종목과 티커 또는 무티커 이름 충돌 방지)
    let self_id = existing.as_ref().map(|x| x.id);
    if let Some(sym) = &s.symbol {
        if let Some(dup) = all_stocks
            .iter()
            .find(|o| Some(o.id) != self_id && o.symbol.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(sym)))
        {
            bail!("티커 '{}' 종목이 이미 있습니다: {} (id={})", sym, dup.name, dup.id);
        }
    } else if !existing.as_ref().is_some_and(|old| old.symbol.is_none() && old.name == s.name)
        && let Some(dup) = all_stocks
            .iter()
            .find(|o| Some(o.id) != self_id && o.symbol.is_none() && o.name.eq_ignore_ascii_case(&s.name))
    {
        bail!("종목 '{}'이(가) 이미 있습니다 (id={})", dup.name, dup.id);
    }

    // 자산군
    if let Some(ac) = &input.asset_class {
        s.asset_class = ac.trim().to_ascii_lowercase();
    }
    if s.asset_class.is_empty() {
        bail!("새 종목에는 asset_class가 필요합니다 (예: equity, bond, gold, cash)");
    }
    let classes = model::load_asset_classes(db).await?;
    if !classes.iter().any(|a| a.code == s.asset_class) {
        bail!(
            "존재하지 않는 asset_class '{}'. 사용 가능: {}",
            s.asset_class,
            classes.iter().map(|a| a.code.as_str()).collect::<Vec<_>>().join(", ")
        );
    }

    let sectors = model::load_sectors(db).await?;
    s.sector_weights = resolve_sector_weights(&s.asset_class, input.sector, input.sector_allocations, &s.sector_weights, &sectors)?;
    warn_unclassified(&s.name, &s.asset_class, &s.sector_weights, warnings);

    if let Some(t) = input.target_weight {
        s.target_weight = t.map(|v| check_weight("target_weight", v)).transpose()?;
    }
    if let Some(tags) = input.exposures {
        s.exposures = normalize_tags(tags);
    }
    if let Some(tags) = input.strategy_tags {
        s.strategy_tags = normalize_tags(tags);
    }
    if let Some(note) = input.note {
        s.note = opt_text(note);
    }

    let ts = now();
    let mut active = stock::ActiveModel {
        family_only: Set(false),
        portfolio_id: Set(db.id),
        id: NotSet,
        stock_master_id: NotSet,
        asset_class: Set(s.asset_class.clone()),
        target_weight: Set(s.target_weight),
        exposures: Set(serde_json::to_string(&s.exposures)?),
        strategy_tags: Set(serde_json::to_string(&s.strategy_tags)?),
        note: Set(s.note.clone()),
        created_at: NotSet,
        updated_at: Set(ts.clone()),
    };

    match existing {
        None => {
            active.created_at = Set(ts);
            let stock_id = stock_catalog::save(db, None, active, &s.name, s.symbol.as_deref(), None).await?;
            if !s.sector_weights.is_empty() {
                replace_stock_sectors(db, stock_id, &s.sector_weights).await?;
            }
            Ok(stock_id)
        }
        Some(old) => {
            change_stock_sectors(db, &old, &s.name, &s.sector_weights, &sectors, input.sector_change_reason, &ts).await?;
            if s.name == old.name && s.symbol == old.symbol {
                active.id = Set(old.id);
                active.update(&db.conn).await?;
            } else {
                stock_catalog::save(db, Some(old.id), active, &s.name, s.symbol.as_deref(), s.display_name.as_deref()).await?;
            }
            Ok(old.id)
        }
    }
}

/// ETF 비교표에서 관심 종목을 추가한다. 가족 분류가 있으면 분류와 목표를 유지하며 전환한다.
pub async fn watch_etf_stock(
    db: &PortfolioDb,
    sector_id: i64,
    etf: &str,
    symbol: &str,
    name: &str,
    reviewed: &[i64],
) -> Result<i64> {
    let txn = db.begin_write().await?;
    crate::stock_review::ensure_reviewed(&txn,name,reviewed).await?;
    let sector = model::load_sectors(&txn).await?.into_iter()
        .find(|s| s.id == sector_id && s.benchmark_etfs.iter().any(|code| code == etf))
        .context("벤치마크 설정이 변경되었습니다. 새로고침하세요")?;
    let id = add_watch_stock_in_txn(&txn, symbol, name, Some(sector.id)).await?
        .context("이미 등록된 종목입니다. 기존 분류와 목표를 유지했습니다")?;
    txn.commit().await?;
    Ok(id)
}

pub async fn add_watch_stock(db: &PortfolioDb, symbol: &str, name: &str, market: Option<&str>, reviewed: &[i64]) -> Result<Option<i64>> {
    let txn = db.begin_write().await?;
    crate::stock_review::ensure_reviewed(&txn,name,reviewed).await?;
    // 신규 종목은 확인된 거래소까지 함께 생성한다. 기존 종목의 관리자 수정값은 유지한다.
    stock_catalog::confirm_listing(&txn.conn, symbol, name, market).await?;
    let id = add_watch_stock_in_txn(&txn, symbol, name, None).await?;
    if id.is_none() {
        txn.rollback().await?;
        return Ok(None);
    }
    txn.commit().await?;
    Ok(id)
}

async fn add_watch_stock_in_txn(
    db: &PortfolioDb<DatabaseTransaction>,
    symbol: &str,
    name: &str,
    sector_id: Option<i64>,
) -> Result<Option<i64>> {
    // 시세 조회 이후 다른 요청에서 먼저 등록했는지 쓰기 트랜잭션에서 확인한다.
    let key = crate::research::canonical_symbol(symbol);
    if let Some(existing) = model::load_stocks(db).await?.into_iter().find(|s| {
        s.symbol.as_deref().is_some_and(|ticker| crate::research::canonical_symbol(ticker) == key)
    }) {
        if !existing.family_only {
            return Ok(None);
        }
        stock::ActiveModel {
            portfolio_id: Set(db.id),
            id: Set(existing.id),
            family_only: Set(false),
            updated_at: Set(now()),
            ..Default::default()
        }.update(&db.conn).await?;
        return Ok(Some(existing.id));
    }
    // 같은 이름의 티커 없는 원본 행과 잔고는 사용자가 연결하기 전까지 그대로 보존한다.
    let name = non_empty("name", name)?;
    let ts = now();
    let active = stock::ActiveModel {
        asset_class: Set(EQUITY.into()),
        created_at: Set(ts.clone()),
        updated_at: Set(ts),
        ..Default::default()
    };
    let id = stock_catalog::save(db, None, active, &name, Some(symbol), None).await?;
    if let Some(sector_id) = sector_id {
        replace_stock_sectors(db, id, &SectorWeights::from([(sector_id, 100.0)])).await?;
    }
    Ok(Some(id))
}

/// 종목을 삭제한다. 연결된 보유 잔고가 0일 때만 성공한다(보유 주식이 남아 있으면 거부).
pub async fn delete_stocks(db: &PortfolioDb, ids: &[i64]) -> Result<Vec<String>> {
    if ids.is_empty() {
        bail!("ids 배열이 비어 있습니다");
    }
    let txn = db.begin_write().await?;
    let mut deleted = Vec::new();
    for &id in ids {
        let s = model::load_stock(&txn, id).await?.ok_or_else(|| anyhow!("id={id} 종목이 없습니다"))?;
        delete_unheld_stock(&txn, &s).await?;
        deleted.push(format!("{} (id={id})", s.name));
    }
    txn.commit().await?;
    Ok(deleted)
}

/// 보유분을 보호하고 FK가 걸린 빈 잔고 행만 종목과 함께 정리한다.
async fn delete_unheld_stock(txn: &PortfolioDb<DatabaseTransaction>, stock: &Stock) -> Result<()> {
    if stock.parent_id.is_some() || stock_catalog::identities(&txn.conn, txn.id).await?
        .iter().any(|s| s.parent_id == Some(stock.id))
    {
        bail!("'{}' 종목을 삭제하려면 종목 관리에서 대표 종목 연결을 먼저 해제하세요", stock.name);
    }
    let rows = holding::Entity::find()
        .filter(holding::Column::PortfolioId.eq(txn.id))
        .filter(holding::Column::StockId.eq(stock.id))
        .all(&txn.conn).await?;
    let count = rows.iter().filter(|h| model::has_balance(h.quantity, h.market_value)).count();
    if count > 0 {
        bail!(
            "종목 '{}' (id={})에 보유 잔고 {}건이 남아 있어 삭제할 수 없습니다. 보유 주식이 0일 때만 삭제할 수 있습니다",
            stock.name, stock.id, count
        );
    }
    if !rows.is_empty() {
        holding::Entity::delete_many()
            .filter(holding::Column::PortfolioId.eq(txn.id))
            .filter(holding::Column::StockId.eq(stock.id))
            .exec(&txn.conn).await?;
    }
    stock::Entity::delete_by_id((txn.id, stock.id)).exec(&txn.conn).await?;
    Ok(())
}

/// 매도·탈퇴 등으로 화면에서 사라진 종목도 내가 저장한 분류는 정리할 수 있다.
#[derive(Serialize)]
pub struct FamilyClassification {
    id: i64,
    name: String,
    symbol: Option<String>,
    asset_class: String,
    sector_allocations: Vec<SectorAllocation>,
    target_weight: Option<f64>,
}

pub async fn family_classifications(db: &PortfolioDb) -> Result<Vec<FamilyClassification>> {
    let txn = db.begin().await?;
    let sectors = model::load_sectors(&txn).await?;
    let list = model::load_stocks(&txn).await?.into_iter().filter(|s| s.family_only)
        .map(|s| FamilyClassification {
            id: s.id,
            name: s.name,
            symbol: s.symbol,
            asset_class: s.asset_class,
            sector_allocations: model::named_sector_allocations(&s.sector_weights, &sectors),
            target_weight: s.target_weight,
        }).collect();
    txn.commit().await?;
    Ok(list)
}

pub async fn forget_family_classification(db: &PortfolioDb, id: i64) -> Result<bool> {
    let txn = db.begin_write().await?;
    // 조회한 뒤 본인이 매수하거나 관심 종목으로 전환한 경우에는 삭제하지 않는다.
    let Some(stock) = model::load_stock(&txn, id).await?.filter(|s| s.family_only) else {
        return Ok(false);
    };
    delete_unheld_stock(&txn, &stock).await?;
    txn.commit().await?;
    Ok(true)
}

#[derive(Debug, Deserialize)]
pub struct StockAllocationInput {
    pub id: i64,
    pub asset_class: String,
    /// 단일 섹터를 100%로 지정하는 기존 입력
    #[serde(default, deserialize_with = "nullable")]
    pub sector: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub sector_allocations: Option<Option<Vec<SectorAllocation>>>,
    /// 종목 목표 비중 (%). 생략하면 기존 값 유지, null이면 비움
    #[serde(default, deserialize_with = "nullable")]
    pub target_weight: Option<Option<f64>>,
    /// 기존 종목의 섹터 비중이 바뀔 때 기록할 사유
    #[serde(default)]
    pub sector_change_reason: Option<String>,
}

/// 종목의 자산군·섹터 기여 비중·목표 비중과 변경 이력을 함께 저장한다.
pub async fn update_stock_allocations(db: &PortfolioDb, items: Vec<StockAllocationInput>) -> Result<WriteResult> {
    let txn = db.begin_write().await?;
    let result = allocations_in_txn(&txn, items).await?;
    txn.commit().await?;
    Ok(result)
}

/// 가족에게만 있는 종목을 로그인한 사용자의 기준으로 분류한다.
pub async fn update_combined_allocations(
    db: &PortfolioDb,
    items: Vec<StockAllocationInput>,
) -> Result<WriteResult> {
    let txn = db.begin_write().await?;
    // 음수 ID와 가족 소속을 저장 트랜잭션에서 재확인한다.
    let (combined, _) = crate::family::combined_in_txn(&txn).await?;
    let result = update_combined_allocations_in_txn(&txn, &combined, items).await?;
    txn.commit().await?;
    Ok(result)
}

pub(crate) async fn update_combined_allocations_in_txn(
    txn: &PortfolioDb<DatabaseTransaction>,
    combined: &model::Portfolio,
    mut items: Vec<StockAllocationInput>,
) -> Result<WriteResult> {
    let mut created = std::collections::HashSet::new();
    for item in items.iter_mut().filter(|item| item.id < 0) {
        let source = combined.stock(item.id).context("가족 보유 종목이 변경되었습니다. 새로고침하세요")?;
        if !created.insert(item.id) {
            bail!("같은 종목을 두 번 지정할 수 없습니다");
        }
        // 합산 시 내 종목과 매칭된 경우에는 이미 양수 ID를 갖는다.
        let code = item.asset_class.trim().to_ascii_lowercase();
        if code == crate::family::UNASSIGNED || combined.asset_class(&code).is_none() {
            bail!("{}에 적용할 내 자산군을 선택하세요", source.name);
        }
        let active = stock::ActiveModel {
            family_only: Set(true),
            asset_class: Set(code),
            ..Default::default()
        };
        let member_stock_id = item.id;
        item.id = stock_catalog::save(txn, None, active, &source.name, source.symbol.as_deref(), None).await?;
        if source.symbol.is_none() && source.asset_class == EQUITY {
            txn.conn.execute_raw(stock_catalog::sql(&txn.conn,
                "INSERT INTO portfolio_family_stock_links(portfolio_id,stock_id,member_stock_id) VALUES(?,?,?)",
                [txn.id.into(), item.id.into(), member_stock_id.into()])).await?;
        }
    }
    allocations_in_txn(txn, items).await
}

async fn allocations_in_txn(txn: &PortfolioDb<DatabaseTransaction>, items: Vec<StockAllocationInput>) -> Result<WriteResult> {
    if items.is_empty() {
        bail!("stocks 배열이 비어 있습니다");
    }
    let classes = model::load_asset_classes(txn).await?;
    let sectors = model::load_sectors(txn).await?;

    let mut ids = Vec::new();
    let mut warnings = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let old = model::load_stock(txn, item.id)
            .await?
            .ok_or_else(|| anyhow!("stocks[{idx}]: id={} 종목이 없습니다", item.id))?;
        if let Some(parent) = old.parent_id {
            bail!("대표 종목(id={parent})에 연결된 원본입니다. 대표 종목에서 분류를 수정하세요");
        }
        let ac = item.asset_class.trim().to_ascii_lowercase();
        if !classes.iter().any(|a| a.code == ac) {
            bail!(
                "stocks[{idx}] ({}): 존재하지 않는 asset_class '{ac}'. 사용 가능: {}",
                old.name,
                classes.iter().map(|a| a.code.as_str()).collect::<Vec<_>>().join(", ")
            );
        }

        let weights = resolve_sector_weights(&ac, item.sector, item.sector_allocations, &old.sector_weights, &sectors)
            .with_context(|| format!("stocks[{idx}] ({})", old.name))?;
        warn_unclassified(&old.name, &ac, &weights, &mut warnings);

        let new_target = match item.target_weight {
            Some(t) => t.map(|v| check_weight("target_weight", v)).transpose()?,
            None => old.target_weight,
        };

        let ts = now();
        change_stock_sectors(txn, &old, &old.name, &weights, &sectors, item.sector_change_reason, &ts)
            .await
            .with_context(|| format!("stocks[{idx}] ({})", old.name))?;

        if old.asset_class != ac || old.sector_weights != weights || old.target_weight != new_target {
            stock::ActiveModel {
                portfolio_id: Set(txn.id),
                id: Set(old.id),
                asset_class: Set(ac),
                target_weight: Set(new_target),
                updated_at: Set(ts),
                ..Default::default()
            }
            .update(&txn.conn)
            .await?;
        }
        ids.push(old.id);
    }

    Ok(WriteResult { ids, warnings })
}

// ───────────────────────── 보유 잔고 원장 (holdings: REST API · 시드 · XLSX 전용) ─────────────────────────

#[derive(Debug, Default, Deserialize)]
pub struct HoldingInput {
    pub id: Option<i64>,
    /// 연결할 종목 id (stocks.id). 생략하면 name/symbol로 기존 종목을 찾거나 새 종목을 자동 생성한다.
    pub stock_id: Option<i64>,
    pub name: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub symbol: Option<Option<String>>,
    pub asset_class: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub sector: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub target_weight: Option<Option<f64>>,
    pub exposures: Option<Vec<String>>,
    pub strategy_tags: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub note: Option<Option<String>>,
    pub owner: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub account_id: Option<Option<i64>>,
    pub currency: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub quantity: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub price: Option<Option<f64>>,
    pub market_value: Option<f64>,
    #[serde(default, deserialize_with = "nullable")]
    pub cost_basis: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub purchase_amount: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub unrealized_gain: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub return_rate: Option<Option<f64>>,
}

pub async fn upsert_holdings(db: &PortfolioDb, items: Vec<HoldingInput>) -> Result<WriteResult> {
    if items.is_empty() {
        bail!("holdings 배열이 비어 있습니다");
    }
    let txn = db.begin_write().await?;
    let mut ids = Vec::new();
    let mut warnings = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let label = item
            .name
            .clone()
            .or_else(|| item.stock_id.map(|id| format!("stock_id={id}")))
            .or_else(|| item.id.map(|id| format!("id={id}")))
            .unwrap_or_default();
        let id = upsert_holding_in_txn(&txn, item, &mut warnings)
            .await
            .with_context(|| format!("holdings[{idx}] ({label}) 처리 실패"))?;
        ids.push(id);
    }
    promote_held_stocks(&txn).await?;
    warnings.extend(same_account_holding_warnings(&txn, &ids).await?);
    txn.commit().await?;
    Ok(WriteResult { ids, warnings })
}

/// 분류만 만든 종목을 본인이 매수하면 내 관리 종목으로 전환한다. 매도 후에도 기존 전략을 보존한다.
pub(crate) async fn promote_held_stocks(db: &PortfolioDb<DatabaseTransaction>) -> Result<()> {
    // model::has_balance와 같은 기준으로, 한 계좌라도 실제 수량 또는 평가액이 있어야 전환한다.
    db.conn.execute_raw(Statement::from_sql_and_values(
        db.conn.get_database_backend(),
        "UPDATE portfolio_stocks SET family_only=FALSE WHERE portfolio_id=? AND family_only=TRUE
         AND EXISTS (SELECT 1 FROM portfolio_holdings h WHERE h.portfolio_id=portfolio_stocks.portfolio_id
                     AND h.stock_id=portfolio_stocks.id
                     AND (ABS(h.market_value)>? OR ABS(COALESCE(h.quantity, 0))>?))",
        [db.id.into(), model::HOLDING_EPSILON.into(), model::HOLDING_EPSILON.into()],
    )).await?;
    Ok(())
}

async fn upsert_holding_in_txn(db: &PortfolioDb<DatabaseTransaction>, input: HoldingInput, warnings: &mut Vec<String>) -> Result<i64> {
    let existing = match input.id {
        Some(id) => Some(model::load_holding(db, id).await?.ok_or_else(|| anyhow!("id={id} 보유 내역이 없습니다"))?),
        None => None,
    };
    let is_new = existing.is_none();

    let stock_id = match (input.stock_id, &existing) {
        (Some(sid), Some(old)) if sid != old.stock_id && model::load_stock(db, old.stock_id).await?
            .is_some_and(|s| s.parent_id == Some(sid)) => old.stock_id,
        (Some(sid), _) => {
            if model::load_stock(db, sid).await?.is_none() {
                bail!("stock_id={sid} 종목이 없습니다");
            }
            sid
        }
        (None, Some(old)) => old.stock_id,
        (None, None) => {
            // 새 보유 내역에 stock_id가 없으면 name/symbol로 기존 stocks를 찾거나 자동 등록한다
            let stocks = model::load_stocks(db).await?;
            let req_sym = input
                .symbol
                .as_ref()
                .and_then(|o| opt_text(o.clone()))
                .map(|s| s.to_ascii_uppercase());
            let req_name = input.name.as_deref().map(str::trim).filter(|s| !s.is_empty());

            let by_name_without_symbol = || {
                req_name.and_then(|name| stocks.iter().find(|s| s.symbol.is_none() && s.name.eq_ignore_ascii_case(name)))
            };
            let matched = if let Some(sym) = &req_sym {
                Stock::by_symbol(&stocks, sym)
                    // 자동 등록이 이름만 같은 가족 분류를 관심 종목으로 덮어쓰지 않도록 먼저 연결한다.
                    .or_else(|| by_name_without_symbol().filter(|s| s.family_only))
                    .map(|s| s.id)
            } else if let Some(n) = req_name {
                by_name_without_symbol()
                    .or_else(|| {
                        let by_name: Vec<&Stock> = stocks.iter().filter(|s| s.name.eq_ignore_ascii_case(n)).collect();
                        (by_name.len() == 1).then(|| by_name[0])
                    })
                    .map(|s| s.id)
            } else {
                None
            };

            match matched {
                Some(sid) => sid,
                None => {
                    upsert_stock_in_txn(
                        db,
                        StockInput {
                            id: None,
                            name: input.name.clone(),
                            symbol: input.symbol.clone(),
                            asset_class: input.asset_class.clone(),
                            sector: input.sector.clone(),
                            sector_allocations: None,
                            target_weight: input.target_weight,
                            exposures: input.exposures.clone(),
                            strategy_tags: input.strategy_tags.clone(),
                            note: input.note.clone(),
                            sector_change_reason: None,
                        },
                        warnings,
                    )
                    .await?
                }
            }
        }
    };

    let stock_name = model::load_stock(db, stock_id).await?.map(|s| s.name).unwrap_or_else(|| format!("stock_id={stock_id}"));

    let mut h = existing.clone().unwrap_or(Holding {
        member_fx: None,
        id: 0,
        stock_id,
        owner: "가족".into(),
        account_id: None,
        currency: "KRW".into(),
        quantity: None,
        price: None,
        market_value: 0.0,
        cost_basis: None,
        purchase_amount: None,
        unrealized_gain: None,
        return_rate: None,
        updated_at: String::new(),
    });
    h.stock_id = stock_id;

    if let Some(owner) = &input.owner {
        h.owner = non_empty("owner", owner)?;
    }

    // 계좌
    if let Some(account_id) = input.account_id {
        if let Some(id) = account_id
            && account::Entity::find_by_id((db.id, id)).one(&db.conn).await?.is_none()
        {
            bail!("id={id} 계좌가 없습니다. 계좌 API(/api/accounts)로 먼저 등록하세요");
        }
        h.account_id = account_id;
    }

    // 통화
    if let Some(c) = &input.currency {
        h.currency = normalize_currency(c)?;
    }
    if fx_rate::Entity::find_by_id((db.id, h.currency.clone())).one(&db.conn).await?.is_none() {
        bail!("{} 환율이 등록되어 있지 않습니다. 먼저 시세·환율 API(/api/market-data)로 등록하세요", h.currency);
    }

    // 수량·가격·평가액
    if let Some(q) = input.quantity {
        h.quantity = q.map(|v| check_non_negative("quantity", v)).transpose()?;
    }
    if let Some(p) = input.price {
        h.price = p.map(|v| check_non_negative("price", v)).transpose()?;
    }
    if let Some(mv) = input.market_value
        && !mv.is_finite()
    {
        bail!("market_value가 올바른 숫자가 아닙니다");
    }
    match (h.quantity, h.price) {
        (Some(q), Some(p)) => {
            let computed = q * p;
            if let Some(mv) = input.market_value
                && (mv - computed).abs() > 1e-6 * computed.abs().max(1.0)
            {
                warnings.push(format!(
                    "{stock_name}: quantity×price({computed})가 우선 적용되어 market_value({mv})는 무시되었습니다. \
                     평가액을 직접 지정하려면 quantity 또는 price를 null로 보내세요"
                ));
            }
            h.market_value = computed;
        }
        _ => match input.market_value {
            Some(mv) => h.market_value = mv,
            None if is_new => bail!("새 보유 내역에는 market_value(보유 통화 기준) 또는 quantity와 price가 필요합니다"),
            None => {}
        },
    }

    if let Some(cb) = input.cost_basis {
        h.cost_basis = cb;
    }
    if let Some(pa) = input.purchase_amount {
        h.purchase_amount = pa;
    }
    if let Some(ug) = input.unrealized_gain {
        h.unrealized_gain = ug;
    }
    if let Some(rr) = input.return_rate {
        h.return_rate = rr;
    }

    let ts = now();
    let mut active = holding::ActiveModel {
        portfolio_id: Set(db.id),
        id: NotSet,
        stock_id: Set(h.stock_id),
        api_provider: Set(None),
        owner: Set(h.owner.clone()),
        account_id: Set(h.account_id),
        currency: Set(h.currency.clone()),
        quantity: Set(h.quantity),
        price: Set(h.price),
        market_value: Set(h.market_value),
        cost_basis: Set(h.cost_basis),
        purchase_amount: Set(h.purchase_amount),
        unrealized_gain: Set(h.unrealized_gain),
        return_rate: Set(h.return_rate),
        created_at: NotSet,
        updated_at: Set(ts.clone()),
    };

    match existing {
        None => {
            active.id = Set(db.next_id(LocalId::Holding).await?);
            active.created_at = Set(ts);
            Ok(active.insert(&db.conn).await?.id)
        }
        Some(old) => {
            active.id = Set(old.id);
            active.update(&db.conn).await?;
            Ok(old.id)
        }
    }
}

/// 같은 계좌에 같은 종목(stock_id)의 보유 행이 중복 등록된 경우 경고를 만든다.
async fn same_account_holding_warnings<C: ConnectionTrait>(db: &PortfolioDb<C>, saved: &[i64]) -> Result<Vec<String>> {
    let mut holdings = model::load_holdings(db).await?;
    let mut stocks = model::load_stocks(db).await?;
    model::resolve_stocks(&mut stocks, &mut holdings);
    let mut warnings = Vec::new();
    let mut checked: Vec<(i64, i64)> = Vec::new();
    for h in holdings.iter().filter(|h| saved.contains(&h.id)) {
        for other in holdings.iter().filter(|o| o.id != h.id && o.stock_id == h.stock_id) {
            let pair = (h.id.min(other.id), h.id.max(other.id));
            if checked.contains(&pair) {
                continue;
            }
            checked.push(pair);
            if h.account_id.is_some() && other.account_id == h.account_id {
                let name = stocks.iter().find(|s| s.id == h.stock_id).map(|s| s.name.as_str()).unwrap_or("종목");
                warnings.push(format!(
                    "{name}: id={}와 id={}가 같은 계좌의 같은 종목입니다. 중복 입력이라면 한쪽을 지우고 수량을 합치세요",
                    pair.0, pair.1
                ));
            }
        }
    }
    Ok(warnings)
}

/// 보유 잔고 행을 삭제한다. 소속 종목(stocks)은 유지되며 보유 0 상태의 모니터링 종목이 된다.
pub async fn delete_holdings(db: &PortfolioDb, ids: &[i64]) -> Result<Vec<String>> {
    if ids.is_empty() {
        bail!("ids 배열이 비어 있습니다");
    }
    let txn = db.begin_write().await?;
    let stocks = model::load_stocks(&txn).await?;
    let mut names = Vec::new();
    for &id in ids {
        let h = model::load_holding(&txn, id).await?.ok_or_else(|| anyhow!("id={id} 보유 내역이 없습니다"))?;
        holding::Entity::delete_by_id((txn.id, id)).exec(&txn.conn).await?;
        let name = stocks.iter().find(|s| s.id == h.stock_id).map(|s| s.name.as_str()).unwrap_or("종목");
        names.push(format!("{name} (id={id})"));
    }
    txn.commit().await?;
    Ok(names)
}

// ───────────────────────── 계좌 (REST API 전용) ─────────────────────────

#[derive(Debug, Default, Deserialize)]
pub struct AccountInput {
    pub id: Option<i64>,
    pub company: Option<String>,
    pub account_number: Option<String>,
    pub account_type: Option<String>,
    #[serde(default)]
    pub create_only: bool,
}

/// "general(종합), isa(ISA), ..."
fn account_type_options() -> String {
    AccountType::ALL.iter().map(|t| format!("{}({})", t.code(), t.label())).collect::<Vec<_>>().join(", ")
}

fn parse_account_type(s: &str) -> Result<AccountType> {
    AccountType::parse(s).ok_or_else(|| anyhow!("알 수 없는 account_type '{s}'. 사용 가능: {}", account_type_options()))
}

/// 계좌번호 비교용: 영문·숫자만 남긴다 ("123-45-678901"과 "12345678901"은 같은 계좌)
fn account_number_key(s: &str) -> String {
    s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase()
}

fn same_account(a: &Account, company: &str, number: &str) -> bool {
    a.company.eq_ignore_ascii_case(company) && account_number_key(&a.account_number) == account_number_key(number)
}

pub async fn upsert_accounts(db: &PortfolioDb, items: Vec<AccountInput>) -> Result<Vec<i64>> {
    if items.is_empty() {
        bail!("accounts 배열이 비어 있습니다");
    }
    let txn = db.begin_write().await?;
    let mut ids = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let id = upsert_account(&txn, item).await.with_context(|| format!("accounts[{idx}] 처리 실패"))?;
        ids.push(id);
    }
    txn.commit().await?;
    Ok(ids)
}

/// id가 있으면 그 계좌를, 없으면 (증권회사, 계좌번호)가 같은 계좌를 수정하고, 둘 다 없으면 새로 만든다.
async fn upsert_account(db: &PortfolioDb<DatabaseTransaction>, input: AccountInput) -> Result<i64> {
    let company = input.company.as_deref().map(|c| non_empty("company", c)).transpose()?;
    let number = input.account_number.as_deref().map(|n| non_empty("account_number", n)).transpose()?;
    if let Some(n) = &number
        && account_number_key(n).is_empty()
    {
        bail!("account_number에 영문·숫자가 없습니다 (입력: {n})");
    }
    let account_type = input.account_type.as_deref().map(parse_account_type).transpose()?;

    let accounts = model::load_accounts(db).await?;
    let (existing, company, number) = match input.id {
        Some(id) => {
            let old = accounts.iter().find(|a| a.id == id).cloned().ok_or_else(|| anyhow!("id={id} 계좌가 없습니다"))?;
            let company = company.unwrap_or_else(|| old.company.clone());
            let number = number.unwrap_or_else(|| old.account_number.clone());
            (Some(old), company, number)
        }
        None => {
            let (Some(company), Some(number)) = (company, number) else {
                bail!("새 계좌에는 company와 account_number가 필요합니다 (기존 계좌를 고치려면 id를 지정)");
            };
            // 같은 계좌를 찾았으면 저장된 표기(대소문자·하이픈)는 그대로 둔다. 표기를 고치려면 id로 수정
            match accounts.iter().find(|a| same_account(a, &company, &number)).cloned() {
                Some(old) => {
                    let (company, number) = (old.company.clone(), old.account_number.clone());
                    (Some(old), company, number)
                }
                None => (None, company, number),
            }
        }
    };
    if input.create_only
        && let Some(old) = &existing
    {
        bail!("{} 계좌가 이미 있습니다", old.label());
    }
    let existing_id = existing.as_ref().map(|a| a.id);
    if let Some(dup) = accounts.iter().find(|a| Some(a.id) != existing_id && same_account(a, &company, &number)) {
        bail!("{} 계좌가 이미 있습니다 (id={})", dup.label(), dup.id);
    }
    let account_type = match (account_type, &existing) {
        (Some(t), _) => t,
        (None, Some(old)) => old.account_type,
        (None, None) => bail!("새 계좌에는 account_type이 필요합니다: {}", account_type_options()),
    };

    let ts = now();
    let mut active = account::ActiveModel {
        portfolio_id: Set(db.id),
        id: NotSet,
        company: Set(company),
        account_number: Set(number),
        account_type: Set(account_type.code().to_string()),
        created_at: NotSet,
        updated_at: Set(ts.clone()),
        last_synced_at: NotSet,
    };
    match existing_id {
        None => {
            active.id = Set(db.next_id(LocalId::Account).await?);
            active.created_at = Set(ts);
            Ok(active.insert(&db.conn).await?.id)
        }
        Some(id) => {
            active.id = Set(id);
            active.update(&db.conn).await?;
            Ok(id)
        }
    }
}

/// 계좌와 연결된 보유 잔고를 함께 삭제한다.
pub async fn delete_accounts(db: &PortfolioDb, ids: &[i64]) -> Result<Vec<String>> {
    if ids.is_empty() {
        bail!("ids 배열이 비어 있습니다");
    }
    let txn = db.begin_write().await?;
    let mut deleted = Vec::new();
    for &id in ids {
        let a = model::load_account(&txn, id).await?.ok_or_else(|| anyhow!("id={id} 계좌가 없습니다"))?;
        holding::Entity::delete_many()
            .filter(holding::Column::PortfolioId.eq(txn.id))
            .filter(holding::Column::AccountId.eq(id))
            .exec(&txn.conn)
            .await?;
        account::Entity::delete_by_id((txn.id, id)).exec(&txn.conn).await?;
        deleted.push(format!("{} (id={id})", a.label()));
    }
    txn.commit().await?;
    Ok(deleted)
}

// ───────────────────────── 시세·환율 (REST API 전용) ─────────────────────────

#[derive(Debug, Deserialize)]
pub struct PriceInput {
    /// 특정 보유 행 id (holdings.id)
    pub id: Option<i64>,
    /// 종목 id (stocks.id) — 해당 종목의 모든 계좌 보유분에 적용
    pub stock_id: Option<i64>,
    /// 티커 — 일치하는 종목의 모든 계좌 보유분에 적용
    pub symbol: Option<String>,
    pub price: f64,
}

#[derive(Debug, Default, Deserialize)]
pub struct MarketDataInput {
    pub valuation_date: Option<String>,
    pub fx_rates: Option<BTreeMap<String, f64>>,
    pub prices: Option<Vec<PriceInput>>,
}

#[derive(Debug, Serialize)]
pub struct PriceUpdate {
    pub id: i64,
    pub stock_id: i64,
    pub name: String,
    pub price: f64,
    pub market_value: Option<f64>,
    pub status: &'static str,
    pub message: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MarketDataResult {
    pub valuation_date: Option<String>,
    pub fx_rates: Vec<FxRate>,
    pub prices: Vec<PriceUpdate>,
}

pub async fn update_market_data(db: &PortfolioDb, input: MarketDataInput) -> Result<MarketDataResult> {
    let txn = db.begin_write().await?;

    if let Some(date) = &input.valuation_date {
        let date = check_date("valuation_date", date)?;
        settings::ActiveModel { portfolio_id: Set(txn.id), valuation_date: Set(Some(date)), updated_at: Set(now()), ..Default::default() }
            .update(&txn.conn)
            .await?;
    }

    for (currency, rate) in input.fx_rates.unwrap_or_default() {
        let currency = normalize_currency(&currency)?;
        if !rate.is_finite() || rate <= 0.0 {
            bail!("{currency} 환율은 0보다 커야 합니다 (입력: {rate})");
        }
        if currency == "KRW" {
            if (rate - 1.0).abs() > f64::EPSILON {
                bail!("KRW는 기준 통화라 환율이 항상 1입니다");
            }
            continue;
        }
        let exists = fx_rate::Entity::find_by_id((txn.id, currency.clone())).one(&txn.conn).await?.is_some();
        let active = fx_rate::ActiveModel { portfolio_id: Set(txn.id), currency: Set(currency), rate: Set(rate), updated_at: Set(now()) };
        if exists {
            active.update(&txn.conn).await?;
        } else {
            active.insert(&txn.conn).await?;
        }
    }

    let mut stocks = model::load_stocks(&txn).await?;
    let mut holdings = model::load_holdings(&txn).await?;
    let ids: BTreeMap<_, _> = stocks.iter().map(|s| (s.id, s.effective_id())).collect();
    model::resolve_stocks(&mut stocks, &mut holdings);
    let mut updates = Vec::new();
    for (idx, p) in input.prices.unwrap_or_default().into_iter().enumerate() {
        let price = check_non_negative("price", p.price).with_context(|| format!("prices[{idx}]"))?;
        let targets: Vec<_> = match (p.id, p.stock_id, &p.symbol) {
            (Some(id), _, _) => vec![
                holdings.iter().find(|h| h.id == id).ok_or_else(|| anyhow!("prices[{idx}]: id={id} 보유 내역이 없습니다"))?,
            ],
            (None, Some(sid), _) => {
                let id = ids.get(&sid).ok_or_else(|| anyhow!("prices[{idx}]: stock_id={sid} 종목이 없습니다"))?;
                holdings.iter().filter(|h| h.stock_id == *id).collect()
            }
            (None, None, Some(symbol)) => {
                let st = Stock::by_symbol(&stocks, symbol.trim())
                    .ok_or_else(|| anyhow!("prices[{idx}]: symbol '{symbol}' 종목이 없습니다"))?;
                holdings.iter().filter(|h| h.stock_id == st.id).collect()
            }
            (None, None, None) => bail!("prices[{idx}]: id, stock_id 또는 symbol이 필요합니다"),
        };
        if targets.is_empty() {
            bail!("prices[{idx}]: 종목의 보유 잔고가 없습니다");
        }
        for h in targets {
            let name = stocks
                .iter()
                .find(|s| s.id == h.stock_id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| format!("stock#{}", h.stock_id));
            match h.quantity {
                Some(q) => {
                    let mv = q * price;
                    holding::ActiveModel {
                        portfolio_id: Set(txn.id),
                        id: Set(h.id),
                        price: Set(Some(price)),
                        market_value: Set(mv),
                        updated_at: Set(now()),
                        ..Default::default()
                    }
                    .update(&txn.conn)
                    .await?;
                    updates.push(PriceUpdate {
                        id: h.id,
                        stock_id: h.stock_id,
                        name,
                        price,
                        market_value: Some(mv),
                        status: "updated",
                        message: None,
                    });
                }
                None => updates.push(PriceUpdate {
                    id: h.id,
                    stock_id: h.stock_id,
                    name,
                    price,
                    market_value: None,
                    status: "skipped",
                    message: Some(
                        "수량(quantity)이 없어 가격으로 재평가할 수 없습니다. 보유 API(/api/holdings)로 quantity를 설정하거나 market_value를 직접 수정하세요".into(),
                    ),
                }),
            }
        }
    }

    // 극소 수량도 시세 갱신 후에는 평가액이 보유 기준을 넘을 수 있다.
    if !updates.is_empty() && stocks.iter().any(|s| s.family_only) {
        promote_held_stocks(&txn).await?;
    }
    let valuation_date = model::load_settings(&txn).await?.valuation_date;
    let fx_rates = model::load_fx_rates(&txn).await?;
    txn.commit().await?;
    Ok(MarketDataResult { valuation_date, fx_rates, prices: updates })
}

// ───────────────────────── 전략 (목표 비중) ─────────────────────────

/// 목표 설정 전체
#[derive(Debug, Serialize, SimpleObject)]
pub struct Strategy {
    pub settings: Settings,
    pub fx_rates: Vec<FxRate>,
    pub asset_classes: Vec<AssetClass>,
    pub asset_class_target_sum: f64,
    pub sectors: Vec<Sector>,
    pub sector_target_sum: f64,
    pub sector_groups: Vec<SectorGroup>,
}

pub async fn strategy<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Strategy> {
    let asset_classes = model::load_asset_classes(db).await?;
    let sectors = model::load_sectors(db).await?;
    Ok(Strategy {
        settings: model::load_settings(db).await?,
        fx_rates: model::load_fx_rates(db).await?,
        asset_class_target_sum: asset_classes.iter().map(|a| a.target_weight).sum(),
        asset_classes,
        sector_target_sum: sectors.iter().map(|s| s.target_weight).sum(),
        sectors,
        sector_groups: model::load_sector_groups(db).await?,
    })
}

/// 목표 합계가 100%가 아니면 경고 문구를 돌려준다 (여러 번에 나눠 수정할 수 있도록 오류로 막지는 않는다)
pub async fn target_sum_warnings<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Vec<String>> {
    let s = strategy(db).await?;
    let mut w = Vec::new();
    if (s.asset_class_target_sum - 100.0).abs() > 0.01 {
        w.push(format!("자산군 목표 합계가 {:.2}%입니다 (100% 필요)", s.asset_class_target_sum));
    }
    if !s.sectors.is_empty() && (s.sector_target_sum - 100.0).abs() > 0.01 {
        w.push(format!("주 섹터 목표 합계가 {:.2}%입니다 (100% 필요)", s.sector_target_sum));
    }
    Ok(w)
}

#[derive(Debug, Deserialize, Serialize)]
pub struct AssetClassInput {
    pub code: String,
    pub name: Option<String>,
    pub target_weight: Option<f64>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Option::is_none")]
    pub tolerance_pp: Option<Option<f64>>,
    pub sort_order: Option<i64>,
}

pub(crate) async fn upsert_asset_class_in_txn<C: ConnectionTrait>(db: &PortfolioDb<C>, item: AssetClassInput) -> Result<()> {
    let code = item.code.trim().to_ascii_lowercase();
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("asset_class code는 영문 소문자/숫자/_ 만 사용할 수 있습니다 (입력: {})", item.code);
    }
    let existing: Option<AssetClass> = asset_class::Entity::find_by_id((db.id, code.clone())).one(&db.conn).await?.map(Into::into);
    let is_new = existing.is_none();
    let mut a = match existing {
        Some(a) => a,
        None => AssetClass {
            code: code.clone(),
            name: item.name.clone().ok_or_else(|| anyhow!("새 자산군 '{code}'에는 name이 필요합니다"))?,
            target_weight: 0.0,
            tolerance_pp: None,
            sort_order: asset_class::Entity::find().filter(asset_class::Column::PortfolioId.eq(db.id))
                .order_by_desc(asset_class::Column::SortOrder)
                .one(&db.conn)
                .await?
                .map_or(0, |m| m.sort_order)
                + 1,
        },
    };
    if let Some(name) = &item.name {
        a.name = non_empty("name", name)?;
    }
    if let Some(t) = item.target_weight {
        a.target_weight = check_weight(&format!("{code}.target_weight"), t)?;
    }
    if let Some(t) = item.tolerance_pp {
        a.tolerance_pp = t.map(|v| check_weight("tolerance_pp", v)).transpose()?;
    }
    if let Some(o) = item.sort_order {
        a.sort_order = o;
    }
    let active = asset_class::ActiveModel {
        portfolio_id: Set(db.id),
        code: Set(a.code),
        name: Set(a.name),
        target_weight: Set(a.target_weight),
        tolerance_pp: Set(a.tolerance_pp),
        sort_order: Set(a.sort_order),
    };
    if is_new {
        active.insert(&db.conn).await?;
    } else {
        active.update(&db.conn).await?;
    }
    Ok(())
}

async fn delete_asset_class_in_txn<C: ConnectionTrait>(db: &PortfolioDb<C>, raw_code: &str) -> Result<String> {
    let code = raw_code.trim().to_ascii_lowercase();
    if code == EQUITY {
        bail!("equity(주식 위험자산)는 섹터 계산의 기준이라 삭제할 수 없습니다");
    }
    let used: Vec<_> = stock_catalog::identities(&db.conn, db.id).await?.into_iter()
        .filter(|s| s.asset_class == code).map(|s| s.name).collect();
    if !used.is_empty() {
        bail!("자산군 '{code}'에 종목이 있어 삭제할 수 없습니다: {}", used.join(", "));
    }
    let res = asset_class::Entity::delete_by_id((db.id, code.clone())).exec(&db.conn).await?;
    if res.rows_affected == 0 {
        bail!("자산군 '{code}'이(가) 없습니다");
    }
    Ok(code)
}

async fn delete_sector_by_id_in_txn<C: ConnectionTrait>(db: &PortfolioDb<C>, id: i64) -> Result<String> {
    let sec = sector::Entity::find_by_id((db.id, id))
        .one(&db.conn)
        .await?
        .ok_or_else(|| anyhow!("id={id} 섹터가 없습니다"))?;
    let used: Vec<_> = model::load_stocks(db).await?.into_iter()
        .filter(|s| s.sector_weights.contains_key(&sec.id)).map(|s| s.name).collect();
    if !used.is_empty() {
        bail!(
            "섹터 '{}'에 종목이 있어 삭제할 수 없습니다: {}. 먼저 종목의 섹터를 변경하세요",
            sec.name,
            used.join(", ")
        );
    }
    sector_group_member::Entity::delete_many().filter(sector_group_member::Column::PortfolioId.eq(db.id))
        .filter(sector_group_member::Column::SectorId.eq(sec.id))
        .exec(&db.conn)
        .await?;
    sector::Entity::delete_by_id((db.id, sec.id)).exec(&db.conn).await?;
    Ok(sec.name)
}

#[derive(Debug, Serialize)]
pub struct SaveAllocationResult {
    pub warnings: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SaveAssetClassesInput {
    #[serde(default)]
    pub upsert: Vec<AssetClassInput>,
    #[serde(default)]
    pub delete: Vec<String>,
}

/// 자산군(대분류) 추가·수정·삭제를 하나의 트랜잭션으로 저장한다.
pub async fn save_asset_classes(db: &PortfolioDb, input: SaveAssetClassesInput) -> Result<SaveAllocationResult> {
    if input.upsert.is_empty() && input.delete.is_empty() {
        bail!("변경할 자산군 항목이 없습니다");
    }
    let txn = db.begin_write().await?;

    let mut deleted_codes = Vec::new();
    for raw in input.delete {
        let code = raw.trim().to_ascii_lowercase();
        if deleted_codes.contains(&code) {
            continue;
        }
        delete_asset_class_in_txn(&txn, &code).await?;
        deleted_codes.push(code);
    }

    let mut seen_codes = Vec::new();
    for item in input.upsert {
        let code = item.code.trim().to_ascii_lowercase();
        if seen_codes.contains(&code) {
            bail!("자산군 코드 '{code}'이(가) 중복됩니다");
        }
        seen_codes.push(code);
        upsert_asset_class_in_txn(&txn, item).await?;
    }

    let warnings = target_sum_warnings(&txn).await?;
    txn.commit().await?;
    Ok(SaveAllocationResult { warnings })
}

pub async fn upsert_asset_classes(db: &PortfolioDb, items: Vec<AssetClassInput>) -> Result<Vec<String>> {
    if items.is_empty() {
        bail!("asset_classes 배열이 비어 있습니다");
    }
    let txn = db.begin_write().await?;
    for item in items {
        upsert_asset_class_in_txn(&txn, item).await?;
    }
    let warnings = target_sum_warnings(&txn).await?;
    txn.commit().await?;
    Ok(warnings)
}

fn normalize_benchmarks(items: Vec<String>) -> Result<Vec<String>> {
    let mut seen = std::collections::HashSet::new();
    items.into_iter().map(|raw| {
        let code = raw.trim().to_ascii_uppercase();
        if !crate::research::is_etf_code(&code) {
            bail!("국내 또는 미국 상장 ETF의 종목코드를 입력하세요: {raw}");
        }
        if !seen.insert(code.clone()) {
            bail!("벤치마크 ETF가 중복되었습니다: {code}");
        }
        Ok(code)
    }).collect()
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SectorInput {
    pub name: String,
    pub new_name: Option<String>,
    pub description: Option<String>,
    pub benchmark_etfs: Option<Vec<String>>,
    pub target_weight: Option<f64>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Option::is_none")]
    pub max_weight: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Option::is_none")]
    pub tolerance_pp: Option<Option<f64>>,
    pub sort_order: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct SectorSaveInput {
    /// 기존 섹터 수정 시 id, 새 섹터 생성 시 None
    pub id: Option<i64>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub benchmark_etfs: Option<Vec<String>>,
    pub target_weight: Option<f64>,
    #[serde(default, deserialize_with = "nullable")]
    pub max_weight: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub tolerance_pp: Option<Option<f64>>,
    pub sort_order: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SaveSectorsInput {
    #[serde(default)]
    pub upsert: Vec<SectorSaveInput>,
    #[serde(default)]
    pub delete_ids: Vec<i64>,
}

/// 주 섹터 추가·수정(id 기준 이름 변경 포함)·삭제를 하나의 트랜잭션으로 저장한다.
pub async fn save_sectors(db: &PortfolioDb, input: SaveSectorsInput) -> Result<SaveAllocationResult> {
    if input.upsert.is_empty() && input.delete_ids.is_empty() {
        bail!("변경할 섹터 항목이 없습니다");
    }
    let txn = db.begin_write().await?;

    let mut deleted_ids = Vec::new();
    for id in input.delete_ids {
        if deleted_ids.contains(&id) {
            continue;
        }
        if input.upsert.iter().any(|u| u.id == Some(id)) {
            bail!("id={id} 섹터는 동시에 수정하고 삭제할 수 없습니다");
        }
        delete_sector_by_id_in_txn(&txn, id).await?;
        deleted_ids.push(id);
    }

    let existing = model::load_sectors(&txn).await?;
    let mut next_order = existing.iter().map(|s| s.sort_order).max().unwrap_or(0) + 1;

    let mut updates: Vec<(Sector, Sector)> = Vec::new();
    let mut inserts: Vec<Sector> = Vec::new();
    let mut seen_ids: Vec<i64> = Vec::new();

    for item in input.upsert {
        let name = non_empty("name", &item.name)?;
        let benchmarks = item.benchmark_etfs.map(normalize_benchmarks).transpose()?;
        match item.id {
            Some(id) => {
                if seen_ids.contains(&id) {
                    bail!("id={id} 섹터가 중복 입력되었습니다");
                }
                seen_ids.push(id);
                let old = existing
                    .iter()
                    .find(|s| s.id == id)
                    .cloned()
                    .ok_or_else(|| anyhow!("id={id} 섹터가 없습니다"))?;
                let mut updated = old.clone();
                updated.name = name;
                if let Some(etfs) = benchmarks {
                    updated.benchmark_etfs = etfs;
                }
                if let Some(d) = item.description {
                    updated.description = d.trim().to_string();
                }
                if let Some(t) = item.target_weight {
                    updated.target_weight = check_weight(&format!("{}.target_weight", updated.name), t)?;
                }
                if let Some(m) = item.max_weight {
                    updated.max_weight = m.map(|v| check_weight("max_weight", v)).transpose()?;
                }
                if let Some(t) = item.tolerance_pp {
                    updated.tolerance_pp = t.map(|v| check_weight("tolerance_pp", v)).transpose()?;
                }
                if let Some(o) = item.sort_order {
                    updated.sort_order = o;
                }
                updates.push((old, updated));
            }
            None => {
                let target_weight = match item.target_weight {
                    Some(t) => check_weight(&format!("{name}.target_weight"), t)?,
                    None => 0.0,
                };
                let max_weight = match item.max_weight {
                    Some(m) => m.map(|v| check_weight("max_weight", v)).transpose()?,
                    None => None,
                };
                let tolerance_pp = match item.tolerance_pp {
                    Some(t) => t.map(|v| check_weight("tolerance_pp", v)).transpose()?,
                    None => None,
                };
                let sort_order = item.sort_order.unwrap_or_else(|| {
                    let o = next_order;
                    next_order += 1;
                    o
                });
                inserts.push(Sector {
                    id: 0,
                    name,
                    description: item.description.unwrap_or_default().trim().to_string(),
                    benchmark_etfs: benchmarks.unwrap_or_default(),
                    target_weight,
                    max_weight,
                    tolerance_pp,
                    sort_order,
                });
            }
        }
    }

    // 최종 섹터 이름 중복 검사 (대소문자 무시, SQLite COLLATE NOCASE와 일치)
    let mut final_names: Vec<String> = Vec::new();
    for s in &existing {
        if !seen_ids.contains(&s.id) {
            final_names.push(s.name.clone());
        }
    }
    for (_, s) in &updates {
        if final_names.iter().any(|n| n.eq_ignore_ascii_case(&s.name)) {
            bail!("섹터 이름 '{}'이(가) 중복됩니다", s.name);
        }
        final_names.push(s.name.clone());
    }
    for s in &inserts {
        if final_names.iter().any(|n| n.eq_ignore_ascii_case(&s.name)) {
            bail!("섹터 이름 '{}'이(가) 중복됩니다", s.name);
        }
        final_names.push(s.name.clone());
    }

    // 이름 맞바꾸기 등 일시적 UNIQUE 충돌을 피하기 위해 이름이 바뀌는 행은 먼저 임시 이름으로 변경한다
    for (idx, (old, updated)) in updates.iter().enumerate() {
        if !old.name.eq_ignore_ascii_case(&updated.name) {
            sector::ActiveModel {
                portfolio_id: Set(txn.id),
                id: Set(updated.id),
                name: Set(format!("__tmp_sector_rename_{}_{}", updated.id, idx)),
                ..Default::default()
            }
            .update(&txn.conn)
            .await?;
        }
    }
    for (_, s) in updates {
        sector::ActiveModel {
            portfolio_id: Set(txn.id),
            id: Set(s.id),
            name: Set(s.name),
            description: Set(s.description),
            benchmark_etfs: Set(serde_json::to_string(&s.benchmark_etfs)?),
            target_weight: Set(s.target_weight),
            max_weight: Set(s.max_weight),
            tolerance_pp: Set(s.tolerance_pp),
            sort_order: Set(s.sort_order),
        }
        .update(&txn.conn)
        .await?;
    }
    for s in inserts {
        sector::ActiveModel {
            portfolio_id: Set(txn.id),
            id: Set(txn.next_id(LocalId::Sector).await?),
            name: Set(s.name),
            description: Set(s.description),
            benchmark_etfs: Set(serde_json::to_string(&s.benchmark_etfs)?),
            target_weight: Set(s.target_weight),
            max_weight: Set(s.max_weight),
            tolerance_pp: Set(s.tolerance_pp),
            sort_order: Set(s.sort_order),
        }
        .insert(&txn.conn)
        .await?;
    }

    let warnings = target_sum_warnings(&txn).await?;
    txn.commit().await?;
    Ok(SaveAllocationResult { warnings })
}

pub async fn upsert_sectors(db: &PortfolioDb, items: Vec<SectorInput>) -> Result<Vec<String>> {
    if items.is_empty() {
        bail!("sectors 배열이 비어 있습니다");
    }
    let txn = db.begin_write().await?;
    upsert_sectors_in_txn(&txn, items).await?;
    let warnings = target_sum_warnings(&txn).await?;
    txn.commit().await?;
    Ok(warnings)
}

pub(crate) async fn upsert_sectors_in_txn(
    txn: &PortfolioDb<DatabaseTransaction>,
    items: Vec<SectorInput>,
) -> Result<()> {
    for item in items {
        let name = non_empty("name", &item.name)?;
        let existing = find_sector(txn, &name).await?;
        let is_new = existing.is_none();
        let mut s = match existing {
            Some(s) => s,
            None => Sector {
                id: 0,
                name: name.clone(),
                description: String::new(),
                benchmark_etfs: Vec::new(),
                target_weight: 0.0,
                max_weight: None,
                tolerance_pp: None,
                sort_order: sector::Entity::find().filter(sector::Column::PortfolioId.eq(txn.id))
                    .order_by_desc(sector::Column::SortOrder)
                    .one(&txn.conn)
                    .await?
                    .map_or(0, |m| m.sort_order)
                    + 1,
            },
        };
        if let Some(new_name) = &item.new_name {
            let new_name = non_empty("new_name", new_name)?;
            if let Some(other) = find_sector(txn, &new_name).await?
                && other.id != s.id
            {
                bail!("섹터 이름 '{new_name}'이(가) 이미 존재합니다");
            }
            s.name = new_name;
        }
        if let Some(d) = item.description {
            s.description = d.trim().to_string();
        }
        if let Some(etfs) = item.benchmark_etfs {
            s.benchmark_etfs = normalize_benchmarks(etfs)?;
        }
        if let Some(t) = item.target_weight {
            s.target_weight = check_weight(&format!("{name}.target_weight"), t)?;
        }
        if let Some(m) = item.max_weight {
            s.max_weight = m.map(|v| check_weight("max_weight", v)).transpose()?;
        }
        if let Some(t) = item.tolerance_pp {
            s.tolerance_pp = t.map(|v| check_weight("tolerance_pp", v)).transpose()?;
        }
        if let Some(o) = item.sort_order {
            s.sort_order = o;
        }
        let mut active = sector::ActiveModel {
            portfolio_id: Set(txn.id),
            id: NotSet,
            name: Set(s.name),
            description: Set(s.description),
            benchmark_etfs: Set(serde_json::to_string(&s.benchmark_etfs)?),
            target_weight: Set(s.target_weight),
            max_weight: Set(s.max_weight),
            tolerance_pp: Set(s.tolerance_pp),
            sort_order: Set(s.sort_order),
        };
        if is_new {
            active.id = Set(txn.next_id(LocalId::Sector).await?);
            active.insert(&txn.conn).await?;
        } else {
            active.id = Set(s.id);
            active.update(&txn.conn).await?;
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SectorGroupInput {
    pub name: String,
    pub new_name: Option<String>,
    pub description: Option<String>,
    pub sectors: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Option::is_none")]
    pub target_weight: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Option::is_none")]
    pub max_weight: Option<Option<f64>>,
}

pub async fn upsert_sector_groups(db: &PortfolioDb, items: Vec<SectorGroupInput>) -> Result<()> {
    if items.is_empty() {
        bail!("sector_groups 배열이 비어 있습니다");
    }
    let txn = db.begin_write().await?;
    upsert_sector_groups_in_txn(&txn, items).await?;
    txn.commit().await?;
    Ok(())
}

pub(crate) async fn upsert_sector_groups_in_txn(
    txn: &PortfolioDb<DatabaseTransaction>,
    items: Vec<SectorGroupInput>,
) -> Result<()> {
    for item in items {
        let name = non_empty("name", &item.name)?;
        let groups = model::load_sector_groups(txn).await?;
        let existing = groups.iter().find(|g| g.name.eq_ignore_ascii_case(&name)).cloned();
        let is_new = existing.is_none();
        if is_new && item.sectors.as_ref().is_none_or(|s| s.is_empty()) {
            bail!("새 섹터 그룹 '{name}'에는 sectors(구성 섹터 이름 목록)가 필요합니다");
        }
        let mut g = existing.unwrap_or(SectorGroup {
            id: 0,
            name: name.clone(),
            description: String::new(),
            target_weight: None,
            max_weight: None,
            sectors: Vec::new(),
        });
        if let Some(new_name) = &item.new_name {
            let new_name = non_empty("new_name", new_name)?;
            if groups.iter().any(|o| o.id != g.id && o.name.eq_ignore_ascii_case(&new_name)) {
                bail!("섹터 그룹 이름 '{new_name}'이(가) 이미 존재합니다");
            }
            g.name = new_name;
        }
        if let Some(d) = item.description {
            g.description = d.trim().to_string();
        }
        if let Some(t) = item.target_weight {
            g.target_weight = t.map(|v| check_weight("target_weight", v)).transpose()?;
        }
        if let Some(m) = item.max_weight {
            g.max_weight = m.map(|v| check_weight("max_weight", v)).transpose()?;
        }
        let mut active = sector_group::ActiveModel {
            portfolio_id: Set(txn.id),
            id: NotSet,
            name: Set(g.name),
            description: Set(g.description),
            target_weight: Set(g.target_weight),
            max_weight: Set(g.max_weight),
        };
        let gid = if is_new {
            active.id = Set(txn.next_id(LocalId::SectorGroup).await?);
            active.insert(&txn.conn).await?.id
        } else {
            active.id = Set(g.id);
            active.update(&txn.conn).await?.id
        };
        if let Some(members) = item.sectors {
            sector_group_member::Entity::delete_many().filter(sector_group_member::Column::PortfolioId.eq(txn.id))
                .filter(sector_group_member::Column::GroupId.eq(gid))
                .exec(&txn.conn)
                .await?;
            let mut sector_ids: Vec<i64> = Vec::new();
            for m in members {
                let id = require_sector(txn, &m).await?.id;
                if !sector_ids.contains(&id) {
                    sector_ids.push(id);
                }
            }
            for sector_id in sector_ids {
                sector_group_member::ActiveModel { portfolio_id: Set(txn.id), group_id: Set(gid), sector_id: Set(sector_id) }.insert(&txn.conn).await?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
pub struct DeleteStrategyInput {
    #[serde(default)]
    pub asset_classes: Vec<String>,
    #[serde(default)]
    pub sectors: Vec<String>,
    #[serde(default)]
    pub sector_groups: Vec<String>,
}

pub async fn delete_strategy_items(db: &PortfolioDb, input: DeleteStrategyInput) -> Result<Vec<String>> {
    let txn = db.begin_write().await?;
    let mut deleted = Vec::new();

    for name in &input.sector_groups {
        let group = model::load_sector_groups(&txn)
            .await?
            .into_iter()
            .find(|g| g.name.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| anyhow!("섹터 그룹 '{name}'이(가) 없습니다"))?;
        sector_group_member::Entity::delete_many().filter(sector_group_member::Column::PortfolioId.eq(txn.id))
            .filter(sector_group_member::Column::GroupId.eq(group.id))
            .exec(&txn.conn)
            .await?;
        sector_group::Entity::delete_by_id((txn.id, group.id)).exec(&txn.conn).await?;
        deleted.push(format!("섹터 그룹: {}", group.name));
    }
    for name in &input.sectors {
        let sector = require_sector(&txn, name).await?;
        let removed_name = delete_sector_by_id_in_txn(&txn, sector.id).await?;
        deleted.push(format!("섹터: {removed_name}"));
    }
    for code in &input.asset_classes {
        let removed_code = delete_asset_class_in_txn(&txn, code).await?;
        deleted.push(format!("자산군: {removed_code}"));
    }
    if deleted.is_empty() {
        bail!("삭제할 항목이 지정되지 않았습니다");
    }
    txn.commit().await?;
    Ok(deleted)
}

// ───────────────────────── 설정 ─────────────────────────

/// 웹과 MCP가 함께 쓰는 개인 투자 전략 입력. 원장의 평가 기준일은 시세 API에서만 갱신한다.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, deserialize_with = "nullable", skip_serializing_if = "Option::is_none")]
    pub strategy_revised_at: Option<Option<String>>,
    pub single_holding_max_weight: Option<f64>,
    pub holding_buy_stop_pp: Option<f64>,
    pub holding_rebalance_pp: Option<f64>,
    pub rebalance_band_pp: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

pub async fn update_settings(db: &PortfolioDb, input: SettingsInput) -> Result<Settings> {
    let txn = db.begin_write().await?;
    let result = update_settings_in_txn(&txn, input).await?;
    txn.commit().await?;
    Ok(result)
}

pub(crate) async fn update_settings_in_txn(
    txn: &PortfolioDb<DatabaseTransaction>,
    input: SettingsInput,
) -> Result<Settings> {
    let mut s = model::load_settings(txn).await?;
    if let Some(t) = &input.title {
        s.title = non_empty("title", t)?;
    }
    if let Some(d) = input.strategy_revised_at {
        s.strategy_revised_at = opt_text(d).map(|d| check_date("strategy_revised_at", &d)).transpose()?;
    }
    if let Some(v) = input.single_holding_max_weight {
        s.single_holding_max_weight = check_weight("single_holding_max_weight", v)?;
    }
    if let Some(v) = input.holding_buy_stop_pp {
        s.holding_buy_stop_pp = check_weight("holding_buy_stop_pp", v)?;
    }
    if let Some(v) = input.holding_rebalance_pp {
        s.holding_rebalance_pp = check_weight("holding_rebalance_pp", v)?;
    }
    if let Some(v) = input.rebalance_band_pp {
        s.rebalance_band_pp = check_weight("rebalance_band_pp", v)?;
    }
    if let Some(n) = input.notes {
        s.notes = n;
    }
    let saved = settings::ActiveModel {
        portfolio_id: Set(txn.id),
        title: Set(s.title),
        base_currency: Set(s.base_currency),
        valuation_date: Set(s.valuation_date),
        strategy_revised_at: Set(s.strategy_revised_at),
        single_holding_max_weight: Set(s.single_holding_max_weight),
        holding_buy_stop_pp: Set(s.holding_buy_stop_pp),
        holding_rebalance_pp: Set(s.holding_rebalance_pp),
        rebalance_band_pp: Set(s.rebalance_band_pp),
        notes: Set(s.notes),
        updated_at: Set(now()),
    }
    .update(&txn.conn)
    .await?;
    Ok(saved.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDb {
        path: PathBuf,
        db: PortfolioDb,
    }

    impl TempDb {
        async fn new() -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("stock_portfolio_test_{}_{n}.db", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let db = crate::db::connect(&path).await.expect("임시 DB 생성");
            Self { path, db }
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
            let _ = std::fs::remove_file(format!("{}-wal", self.path.display()));
            let _ = std::fs::remove_file(format!("{}-shm", self.path.display()));
        }
    }

    #[tokio::test]
    async fn save_asset_classes_edits_adds_deletes_and_protects_equity() {
        let tmp = TempDb::new().await;

        let res = save_asset_classes(
            &tmp.db,
            SaveAssetClassesInput {
                upsert: vec![
                    AssetClassInput { code: "equity".into(), name: Some("위험자산".into()), target_weight: Some(70.0), tolerance_pp: Some(Some(4.0)), sort_order: Some(1) },
                    AssetClassInput { code: "cash".into(), name: Some("현금".into()), target_weight: Some(10.0), tolerance_pp: Some(None), sort_order: Some(2) },
                    AssetClassInput { code: "bond".into(), name: Some("채권".into()), target_weight: Some(10.0), tolerance_pp: Some(None), sort_order: Some(3) },
                    AssetClassInput { code: "commodity".into(), name: Some("현물".into()), target_weight: Some(10.0), tolerance_pp: Some(Some(2.0)), sort_order: Some(4) },
                ],
                delete: vec!["gold".into()],
            },
        )
        .await
        .expect("저장 성공");
        assert!(res.warnings.is_empty());

        let classes = model::load_asset_classes(&tmp.db).await.unwrap();
        assert_eq!(classes.iter().map(|c| c.code.as_str()).collect::<Vec<_>>(), vec!["equity", "cash", "bond", "commodity"]);
        assert_eq!(classes[0].name, "위험자산");
        assert_eq!(classes[0].tolerance_pp, Some(4.0));
        assert_eq!(classes[3].name, "현물");

        let err = save_asset_classes(
            &tmp.db,
            SaveAssetClassesInput { upsert: vec![], delete: vec!["equity".into()] },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("equity"));
    }

    #[tokio::test]
    async fn sector_benchmarks_preserve_order_and_patch_atomically() {
        use serde_json::{from_value, json};
        let tmp = TempDb::new().await;
        let db = &tmp.db;
        save_sectors(db, from_value(json!({"upsert":[
            {"name":"반도체","benchmark_etfs":[" smh ", "soxx", "091160"]},
            {"name":"기타"}
        ]})).unwrap()).await.unwrap();
        let rows = model::load_sectors(db).await.unwrap();
        assert_eq!(rows[0].benchmark_etfs, ["SMH", "SOXX", "091160"]);
        assert!(rows[1].benchmark_etfs.is_empty());

        upsert_sectors(db, vec![from_value(json!({"name":"반도체","new_name":"칩"})).unwrap()]).await.unwrap();
        for invalid in [json!(["SOXX", "soxx"]), json!([""]), json!(["../url"])] {
            let input = from_value(json!({"upsert":[{"id":rows[0].id,"name":"칩","benchmark_etfs":invalid}],
                "delete_ids":[rows[1].id]})).unwrap();
            assert!(save_sectors(db, input).await.is_err());
        }
        let current = strategy(db).await.unwrap().sectors;
        assert_eq!(current.len(), 2);
        assert_eq!(current[0].name, "칩");
        assert_eq!(current[0].benchmark_etfs, rows[0].benchmark_etfs);
        upsert_sectors(db, vec![from_value(json!({"name":"칩","benchmark_etfs":[]})).unwrap()]).await.unwrap();
        assert!(model::load_sectors(db).await.unwrap()[0].benchmark_etfs.is_empty());
    }

    #[tokio::test]
    async fn save_sectors_supports_rename_swap_add_and_delete_guard() {
        let tmp = TempDb::new().await;

        let res = save_sectors(
            &tmp.db,
            SaveSectorsInput {
                upsert: vec![
                    SectorSaveInput { id: None, name: "AI".into(), description: Some("인공지능".into()), benchmark_etfs: None, target_weight: Some(60.0), max_weight: Some(Some(70.0)), tolerance_pp: Some(None), sort_order: Some(1) },
                    SectorSaveInput { id: None, name: "Energy".into(), description: Some("에너지".into()), benchmark_etfs: None, target_weight: Some(40.0), max_weight: Some(None), tolerance_pp: Some(Some(3.0)), sort_order: Some(2) },
                ],
                delete_ids: vec![],
            },
        )
        .await
        .expect("초기 섹터 생성");
        assert!(!res.warnings.iter().any(|w| w.contains("주 섹터")));

        let secs = model::load_sectors(&tmp.db).await.unwrap();
        assert_eq!(secs.len(), 2);
        let id_ai = secs[0].id;
        let id_energy = secs[1].id;

        upsert_holdings(
            &tmp.db,
            vec![HoldingInput {
                name: Some("NVIDIA".into()),
                symbol: Some(Some("NVDA".into())),
                asset_class: Some("equity".into()),
                sector: Some(Some("AI".into())),
                currency: Some("KRW".into()),
                market_value: Some(1_000_000.0),
                ..Default::default()
            }],
        )
        .await
        .unwrap();

        save_sectors(
            &tmp.db,
            SaveSectorsInput {
                upsert: vec![
                    SectorSaveInput { id: Some(id_ai), name: "Energy".into(), description: None, benchmark_etfs: None, target_weight: Some(50.0), max_weight: None, tolerance_pp: None, sort_order: Some(1) },
                    SectorSaveInput { id: Some(id_energy), name: "AI".into(), description: None, benchmark_etfs: None, target_weight: Some(30.0), max_weight: None, tolerance_pp: None, sort_order: Some(2) },
                    SectorSaveInput { id: None, name: "Bio".into(), description: Some("바이오".into()), benchmark_etfs: None, target_weight: Some(20.0), max_weight: Some(None), tolerance_pp: Some(None), sort_order: Some(3) },
                ],
                delete_ids: vec![],
            },
        )
        .await
        .expect("이름 맞바꾸기 + 추가 성공");

        let err = save_sectors(&tmp.db, SaveSectorsInput { upsert: vec![], delete_ids: vec![id_ai] }).await.unwrap_err();
        assert!(err.to_string().contains("NVIDIA"));

        let del_res = save_sectors(&tmp.db, SaveSectorsInput { upsert: vec![], delete_ids: vec![id_energy] })
            .await
            .expect("빈 섹터 삭제 성공");
        assert!(del_res.warnings.iter().any(|w| w.contains("주 섹터")));
    }

    #[tokio::test]
    async fn update_stock_allocations_logs_sector_changes_and_preserves_holding_value() {
        let tmp = TempDb::new().await;
        save_sectors(
            &tmp.db,
            SaveSectorsInput {
                upsert: vec![
                    SectorSaveInput { id: None, name: "AI".into(), description: None, benchmark_etfs: None, target_weight: Some(50.0), max_weight: None, tolerance_pp: None, sort_order: Some(1) },
                    SectorSaveInput { id: None, name: "Bio".into(), description: None, benchmark_etfs: None, target_weight: Some(50.0), max_weight: None, tolerance_pp: None, sort_order: Some(2) },
                ],
                delete_ids: vec![],
            },
        )
        .await
        .unwrap();

        let txn = tmp.db.begin_write().await.unwrap();
        let stock_id = upsert_stock_in_txn(&txn, StockInput {
            name: Some("테스트종목".into()),
            symbol: Some(Some("TEST".into())),
            asset_class: Some(EQUITY.into()),
            ..Default::default()
        }, &mut Vec::new()).await.unwrap();

        let inserted = holding::ActiveModel {
            portfolio_id: Set(tmp.db.id),
            id: Set(txn.next_id(LocalId::Holding).await.unwrap()),
            stock_id: Set(stock_id),
            api_provider: Set(None),
            owner: Set("가족".into()),
            account_id: Set(None),
            currency: Set("KRW".into()),
            quantity: Set(Some(10.0)),
            price: Set(Some(100.0)),
            market_value: Set(1_234_567.0),
            cost_basis: Set(None),
            purchase_amount: Set(None),
            unrealized_gain: Set(None),
            return_rate: Set(None),
            created_at: Set(now()),
            updated_at: Set(now()),
        }
        .insert(&txn.conn)
        .await
        .unwrap();

        txn.commit().await.unwrap();

        // 사유 누락 시 거부
        let err = update_stock_allocations(
            &tmp.db,
            vec![StockAllocationInput {
                id: stock_id,
                asset_class: "equity".into(),
                sector: Some(Some("AI".into())),
                sector_allocations: None,
                target_weight: None,
                sector_change_reason: None,
            }],
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("sector_change_reason"));

        // 사유 포함 시 성공 + 보유 평가액 보존 + 이력 기록
        update_stock_allocations(
            &tmp.db,
            vec![StockAllocationInput {
                id: stock_id,
                asset_class: "equity".into(),
                sector: Some(Some("AI".into())),
                sector_allocations: None,
                target_weight: Some(Some(5.0)),
                sector_change_reason: Some("초기 분류".into()),
            }],
        )
        .await
        .expect("분류 변경 성공");

        let reloaded_holding = model::load_holding(&tmp.db, inserted.id).await.unwrap().unwrap();
        assert_eq!(reloaded_holding.market_value, 1_234_567.0);
        let reloaded_stock = model::load_stock(&tmp.db, stock_id).await.unwrap().unwrap();
        assert_eq!(reloaded_stock.target_weight, Some(5.0));

        let changes = model::load_sector_changes(&tmp.db, Some(stock_id), 10).await.unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].from_sector, None);
        assert_eq!(changes[0].to_sector.as_deref(), Some("AI"));
        assert_eq!(changes[0].reason, "초기 분류");
    }

    #[tokio::test]
    async fn manual_watch_preserves_tickerless_stock_and_rejects_duplicate_tickers() {
        let tmp = TempDb::new().await;
        let source = upsert_stocks(&tmp.db, vec![StockInput {
            name: Some("엔비디아".into()),
            asset_class: Some(EQUITY.into()),
            target_weight: Some(Some(3.0)),
            ..Default::default()
        }]).await.unwrap().ids[0];

        let id = add_watch_stock(&tmp.db, "NVDA", "엔비디아", None, &[]).await.unwrap().unwrap();
        assert_ne!(source, id);
        assert!(add_watch_stock(&tmp.db, "NVDA.O", "재등록", None, &[]).await.unwrap().is_none());

        let original = model::load_stock(&tmp.db, source).await.unwrap().unwrap();
        assert!(original.symbol.is_none());
        assert_eq!(original.target_weight, Some(3.0));
        let added = model::load_stock(&tmp.db, id).await.unwrap().unwrap();
        assert_eq!(added.symbol.as_deref(), Some("NVDA"));
        assert!(added.target_weight.is_none());
        assert!(added.sector_weights.is_empty());
        assert_eq!(model::load_stocks(&tmp.db).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn delete_stocks_requires_zero_holdings_and_allows_unheld_stocks() {
        let tmp = TempDb::new().await;
        save_sectors(
            &tmp.db,
            SaveSectorsInput {
                upsert: vec![SectorSaveInput {
                    id: None,
                    name: "AI".into(),
                    description: None,
                    benchmark_etfs: None,
                    target_weight: Some(100.0),
                    max_weight: None,
                    tolerance_pp: None,
                    sort_order: Some(1),
                }],
                delete_ids: vec![],
            },
        )
        .await
        .unwrap();

        // 1) 미보유 모니터링 종목 등록 (보유 0)
        let res = upsert_stocks(
            &tmp.db,
            vec![StockInput {
                name: Some("TSMC".into()),
                symbol: Some(Some("tsm".into())),
                asset_class: Some("equity".into()),
                sector: Some(Some("AI".into())),
                target_weight: Some(Some(5.0)),
                note: Some(Some("관심 종목".into())),
                ..Default::default()
            }],
        )
        .await
        .unwrap();
        let tsm_id = res.ids[0];

        // 2) 보유 잔고 추가 (자동으로 기존 TSM 종목과 연결됨)
        let h_res = upsert_holdings(
            &tmp.db,
            vec![HoldingInput {
                symbol: Some(Some("TSM".into())),
                currency: Some("KRW".into()),
                quantity: Some(Some(10.0)),
                price: Some(Some(100_000.0)),
                ..Default::default()
            }],
        )
        .await
        .unwrap();
        let holding_id = h_res.ids[0];
        let loaded_h = model::load_holding(&tmp.db, holding_id).await.unwrap().unwrap();
        assert_eq!(loaded_h.stock_id, tsm_id);

        // 3) 보유 중일 때는 delete_stocks 거부
        let err = delete_stocks(&tmp.db, &[tsm_id]).await.unwrap_err();
        assert!(err.to_string().contains("보유 주식이 0일 때만"));

        // 4) 보유 잔고 삭제 후에도 stocks는 유지(미보유 모니터링 전환)
        delete_holdings(&tmp.db, &[holding_id]).await.unwrap();
        assert!(model::load_stock(&tmp.db, tsm_id).await.unwrap().is_some());

        // 5) 보유가 0이 되었으므로 delete_stocks 성공
        let deleted = delete_stocks(&tmp.db, &[tsm_id]).await.unwrap();
        assert_eq!(deleted.len(), 1);
        assert!(model::load_stock(&tmp.db, tsm_id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn migration_v4_deduplicates_multi_account_holdings_and_maps_sector_changes() {
        use sea_orm::{ConnectOptions, Database, DbBackend, Statement};
        use sea_orm::sqlx::sqlite::SqliteJournalMode;

        static CTR: AtomicUsize = AtomicUsize::new(0);
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("stock_portfolio_mig_v4_{}_{n}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);

        // 1) v1~v3 마이그레이션만 수동 적용 후 기존 스키마 형태로 멀티 계좌 데이터 입력
        {
            let file = path.clone();
            let mut opts = ConnectOptions::new(format!("sqlite://{}", path.display()));
            opts.max_connections(1).min_connections(1).sqlx_logging(false).map_sqlx_sqlite_opts(move |o| {
                o.filename(&file).create_if_missing(true).journal_mode(SqliteJournalMode::Wal).foreign_keys(true)
            });
            let db = Database::connect(opts).await.unwrap();
            for (v, sql) in [
                (1, include_str!("../migrations/001_init.sql")),
                (2, include_str!("../migrations/002_accounts.sql")),
                (3, include_str!("../migrations/003_holding_details.sql")),
            ] {
                db.execute_unprepared(sql).await.unwrap();
                db.execute_unprepared(&format!("PRAGMA user_version = {v}")).await.unwrap();
            }
            db.execute_unprepared(
                "INSERT INTO sectors (name, target_weight) VALUES ('AI', 100);
                 INSERT INTO accounts (company, account_number, account_type) VALUES ('KB증권', '111-01', 'general');
                 INSERT INTO accounts (company, account_number, account_type) VALUES ('미래에셋증권', '222-01', 'isa');
                 INSERT INTO holdings (name, symbol, owner, account_id, asset_class, sector_id, currency, quantity, price, market_value, target_weight, exposures, note)
                   VALUES ('NVIDIA', 'NVDA', '본인', 1, 'equity', 1, 'KRW', 10, 100000, 1000000, 15, '[\"GPU\"]', '대표 메모');
                 INSERT INTO holdings (name, symbol, owner, account_id, asset_class, sector_id, currency, quantity, price, market_value, target_weight)
                   VALUES ('엔비디아', 'nvda', '배우자', 2, 'equity', 1, 'KRW', 5, 100000, 500000, 5);
                 INSERT INTO holdings (name, symbol, owner, account_id, asset_class, currency, market_value)
                   VALUES ('원화 예수금', NULL, '본인', 1, 'cash', 'KRW', 300000);
                 INSERT INTO holdings (name, symbol, owner, account_id, asset_class, currency, market_value)
                   VALUES ('원화 예수금', NULL, '배우자', 2, 'cash', 'KRW', 200000);
                 INSERT INTO sector_changes (holding_id, holding_name, from_sector, to_sector, reason)
                   VALUES (2, '엔비디아', NULL, 'AI', '최초 분류');",
            )
            .await
            .unwrap();
            db.close().await.unwrap();
        }

        // 2) db::connect로 종목 분리와 단일 DB 마이그레이션 실행
        let db = crate::db::connect(&path).await.expect("마이그레이션 성공");
        let ver: i64 = db.conn
            .query_one_raw(Statement::from_string(DbBackend::Sqlite, "PRAGMA user_version"))
            .await
            .unwrap()
            .unwrap()
            .try_get_by_index(0)
            .unwrap();
        assert_eq!(ver, crate::db::SQLITE_VERSION);

        let accounts = model::load_accounts(&db).await.unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(accounts.iter().all(|account| account.last_synced_at.is_none()));
        let stocks = model::load_stocks(&db).await.unwrap();
        let holdings = model::load_holdings(&db).await.unwrap();
        let changes = model::load_sector_changes(&db, None, 10).await.unwrap();

        // NVDA 2건 + 원화 예수금 2건 → stocks 2건, holdings 4건
        assert_eq!(stocks.len(), 2);
        assert_eq!(holdings.len(), 4);

        let nvda = stocks.iter().find(|s| s.symbol.as_deref() == Some("NVDA")).unwrap();
        assert_eq!(nvda.name, "NVIDIA");
        assert_eq!(nvda.target_weight, Some(20.0)); // 15 + 5 합산 보존
        assert_eq!(nvda.exposures, vec!["GPU".to_string()]);
        assert_eq!(nvda.note.as_deref(), Some("대표 메모"));

        let nvda_holdings: Vec<_> = holdings.iter().filter(|h| h.stock_id == nvda.id).collect();
        assert_eq!(nvda_holdings.len(), 2);

        // sector_changes.holding_id=2 가 nvda.id 로 매핑되어야 함
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].stock_id, nvda.id);
        assert_eq!(changes[0].stock_name, "엔비디아");

        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }
}
