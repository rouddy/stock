//! 데이터 변경 작업 (SeaORM). MCP 도구와 시드가 같은 함수를 사용한다.
//!
//! 모든 쓰기 작업은 하나의 트랜잭션으로 실행되어, 중간에 오류가 나면 전체가 롤백된다
//! (커밋 전에 DatabaseTransaction이 drop되면 롤백).

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail};
use async_graphql::SimpleObject;
use sea_orm::ActiveValue::{NotSet, Set};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder,
    TransactionTrait,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::entity::{account, asset_class, fx_rate, holding, sector, sector_change, sector_group, sector_group_member, settings};
use crate::model::{self, Account, AccountType, AssetClass, EQUITY, FxRate, Holding, Sector, SectorGroup, Settings};

/// 필드 없음 → None, null → Some(None), 값 → Some(Some(v))
fn nullable<'de, T, D>(d: D) -> std::result::Result<Option<Option<T>>, D::Error>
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

fn normalize_currency(c: &str) -> Result<String> {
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

async fn find_sector<C: ConnectionTrait>(db: &C, name: &str) -> Result<Option<Sector>> {
    Ok(model::load_sectors(db).await?.into_iter().find(|s| s.name.eq_ignore_ascii_case(name.trim())))
}

async fn require_sector<C: ConnectionTrait>(db: &C, name: &str) -> Result<Sector> {
    let sectors = model::load_sectors(db).await?;
    sectors.iter().find(|s| s.name.eq_ignore_ascii_case(name.trim())).cloned().ok_or_else(|| {
        anyhow!(
            "존재하지 않는 섹터 '{name}'. 사용 가능한 섹터: {}",
            sectors.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
        )
    })
}

async fn holding_names_where<C: ConnectionTrait>(db: &C, filter: sea_orm::Condition) -> Result<Vec<String>> {
    Ok(holding::Entity::find().filter(filter).all(db).await?.into_iter().map(|h| h.name).collect())
}

// ───────────────────────── 종목 ─────────────────────────

#[derive(Debug, Default, Deserialize)]
pub struct HoldingInput {
    pub id: Option<i64>,
    pub name: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub symbol: Option<Option<String>>,
    pub owner: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub account_id: Option<Option<i64>>,
    pub asset_class: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub sector: Option<Option<String>>,
    pub currency: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub quantity: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub price: Option<Option<f64>>,
    pub market_value: Option<f64>,
    #[serde(default, deserialize_with = "nullable")]
    pub target_weight: Option<Option<f64>>,
    pub exposures: Option<Vec<String>>,
    pub strategy_tags: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub note: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub cost_basis: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub purchase_amount: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub unrealized_gain: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub return_rate: Option<Option<f64>>,
    pub sector_change_reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WriteResult {
    pub ids: Vec<i64>,
    pub warnings: Vec<String>,
}

pub async fn upsert_holdings(db: &DatabaseConnection, items: Vec<HoldingInput>) -> Result<WriteResult> {
    if items.is_empty() {
        bail!("holdings 배열이 비어 있습니다");
    }
    let txn = db.begin().await?;
    let mut ids = Vec::new();
    let mut warnings = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let label = item
            .name
            .clone()
            .or_else(|| item.id.map(|id| format!("id={id}")))
            .unwrap_or_default();
        let id = upsert_one(&txn, item, &mut warnings)
            .await
            .with_context(|| format!("holdings[{idx}] ({label}) 처리 실패"))?;
        ids.push(id);
    }
    // 배치 전체를 반영한 뒤에 비교한다 (여러 계좌 행의 섹터를 한 번에 바꾸는 중간 상태로 경고하지 않도록)
    warnings.extend(same_stock_warnings(&txn, &ids).await?);
    txn.commit().await?;
    Ok(WriteResult { ids, warnings })
}

async fn upsert_one<C: ConnectionTrait>(db: &C, input: HoldingInput, warnings: &mut Vec<String>) -> Result<i64> {
    let existing = match input.id {
        Some(id) => Some(model::load_holding(db, id).await?.ok_or_else(|| anyhow!("id={id} 종목이 없습니다"))?),
        None => None,
    };
    let is_new = existing.is_none();
    let mut h = existing.clone().unwrap_or(Holding {
        id: 0,
        name: String::new(),
        symbol: None,
        owner: "가족".into(),
        account_id: None,
        asset_class: String::new(),
        sector_id: None,
        currency: "KRW".into(),
        quantity: None,
        price: None,
        market_value: 0.0,
        target_weight: None,
        exposures: Vec::new(),
        strategy_tags: Vec::new(),
        note: None,
        cost_basis: None,
        purchase_amount: None,
        unrealized_gain: None,
        return_rate: None,
        updated_at: String::new(),
    });

    if let Some(name) = &input.name {
        h.name = non_empty("name", name)?;
    }
    if h.name.is_empty() {
        bail!("새 종목에는 name이 필요합니다");
    }
    if let Some(symbol) = input.symbol {
        h.symbol = opt_text(symbol).map(|s| s.to_ascii_uppercase());
    }
    if let Some(owner) = &input.owner {
        h.owner = non_empty("owner", owner)?;
    }

    // 계좌
    if let Some(account_id) = input.account_id {
        if let Some(id) = account_id
            && account::Entity::find_by_id(id).one(db).await?.is_none()
        {
            bail!("id={id} 계좌가 없습니다. list_accounts로 확인하거나 upsert_accounts로 먼저 등록하세요");
        }
        h.account_id = account_id;
    }

    // 자산군
    if let Some(ac) = &input.asset_class {
        h.asset_class = ac.trim().to_ascii_lowercase();
    }
    if h.asset_class.is_empty() {
        bail!("새 종목에는 asset_class가 필요합니다 (예: equity, bond, gold, cash)");
    }
    let classes = model::load_asset_classes(db).await?;
    if !classes.iter().any(|a| a.code == h.asset_class) {
        bail!(
            "존재하지 않는 asset_class '{}'. 사용 가능: {}",
            h.asset_class,
            classes.iter().map(|a| a.code.as_str()).collect::<Vec<_>>().join(", ")
        );
    }

    // 주 섹터 (equity만)
    match input.sector {
        Some(Some(name)) if !name.trim().is_empty() => {
            if h.asset_class != EQUITY {
                bail!("주 섹터는 asset_class가 equity인 종목에만 지정할 수 있습니다");
            }
            h.sector_id = Some(require_sector(db, &name).await?.id);
        }
        Some(_) => h.sector_id = None,
        None => {}
    }
    if h.asset_class != EQUITY {
        h.sector_id = None;
    } else if h.sector_id.is_none() {
        warnings.push(format!("{}: 주 섹터가 지정되지 않아 '미분류'로 집계됩니다", h.name));
    }

    // 통화
    if let Some(c) = &input.currency {
        h.currency = normalize_currency(c)?;
    }
    if fx_rate::Entity::find_by_id(h.currency.clone()).one(db).await?.is_none() {
        bail!("{} 환율이 등록되어 있지 않습니다. 먼저 update_market_data의 fx_rates로 등록하세요", h.currency);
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
                    "{}: quantity×price({computed})가 우선 적용되어 market_value({mv})는 무시되었습니다. \
                     평가액을 직접 지정하려면 quantity 또는 price를 null로 보내세요",
                    h.name
                ));
            }
            h.market_value = computed;
        }
        _ => match input.market_value {
            Some(mv) => h.market_value = mv,
            None if is_new => bail!("새 종목에는 market_value(보유 통화 기준) 또는 quantity와 price가 필요합니다"),
            None => {}
        },
    }

    if let Some(t) = input.target_weight {
        h.target_weight = t.map(|v| check_weight("target_weight", v)).transpose()?;
    }
    if let Some(tags) = input.exposures {
        h.exposures = normalize_tags(tags);
    }
    if let Some(tags) = input.strategy_tags {
        h.strategy_tags = normalize_tags(tags);
    }
    if let Some(note) = input.note {
        h.note = opt_text(note);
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
        id: NotSet,
        name: Set(h.name.clone()),
        symbol: Set(h.symbol.clone()),
        owner: Set(h.owner.clone()),
        account_id: Set(h.account_id),
        asset_class: Set(h.asset_class.clone()),
        sector_id: Set(h.sector_id),
        currency: Set(h.currency.clone()),
        quantity: Set(h.quantity),
        price: Set(h.price),
        market_value: Set(h.market_value),
        target_weight: Set(h.target_weight),
        exposures: Set(serde_json::to_string(&h.exposures)?),
        strategy_tags: Set(serde_json::to_string(&h.strategy_tags)?),
        note: Set(h.note.clone()),
        cost_basis: Set(h.cost_basis),
        purchase_amount: Set(h.purchase_amount),
        unrealized_gain: Set(h.unrealized_gain),
        return_rate: Set(h.return_rate),
        created_at: NotSet,
        updated_at: Set(ts.clone()),
    };

    match existing {
        None => {
            active.created_at = Set(ts);
            Ok(active.insert(db).await?.id)
        }
        Some(old) => {
            // 주 섹터 변경은 사유와 함께 이력에 남긴다 (전략 문서 3.4)
            if old.sector_id != h.sector_id {
                let reason = opt_text(input.sector_change_reason).ok_or_else(|| {
                    anyhow!("기존 종목의 주 섹터를 바꾸려면 sector_change_reason(변경 사유)이 필요합니다")
                })?;
                let sectors = model::load_sectors(db).await?;
                let name_of = |id: Option<i64>| id.and_then(|id| sectors.iter().find(|s| s.id == id)).map(|s| s.name.clone());
                sector_change::ActiveModel {
                    id: NotSet,
                    holding_id: Set(h.id),
                    holding_name: Set(h.name.clone()),
                    from_sector: Set(name_of(old.sector_id)),
                    to_sector: Set(name_of(h.sector_id)),
                    reason: Set(reason),
                    changed_at: Set(ts),
                }
                .insert(db)
                .await?;
            }
            active.id = Set(h.id);
            active.update(db).await?;
            Ok(h.id)
        }
    }
}

/// 저장한 종목과 같은 종목(티커, 없으면 이름)의 다른 행을 비교해 같은 계좌 중복, 자산군·주 섹터 불일치를 알린다.
/// 종목 한도는 행을 합산해 점검하지만 섹터·자산군은 행마다 집계되므로 분류를 맞춰 두어야 한다.
async fn same_stock_warnings<C: ConnectionTrait>(db: &C, saved: &[i64]) -> Result<Vec<String>> {
    let holdings = model::load_holdings(db).await?;
    let mut warnings = Vec::new();
    let mut checked: Vec<(i64, i64)> = Vec::new();
    for h in holdings.iter().filter(|h| saved.contains(&h.id)) {
        let key = h.stock_key();
        for other in holdings.iter().filter(|o| o.id != h.id && o.stock_key() == key) {
            let pair = (h.id.min(other.id), h.id.max(other.id));
            if checked.contains(&pair) {
                continue;
            }
            checked.push(pair);
            if h.account_id.is_some() && other.account_id == h.account_id {
                warnings.push(format!(
                    "{}: id={}와 id={}가 같은 계좌의 같은 종목입니다. 중복 입력이라면 한쪽을 지우고 수량을 합치세요",
                    h.name, pair.0, pair.1
                ));
            }
            if other.asset_class != h.asset_class || other.sector_id != h.sector_id {
                warnings.push(format!(
                    "{}: 같은 종목인 id={}와 id={}의 자산군 또는 주 섹터가 다릅니다. 섹터 비중이 행마다 따로 집계되니 맞춰 주세요",
                    h.name, pair.0, pair.1
                ));
            }
        }
    }
    Ok(warnings)
}

pub async fn delete_holdings(db: &DatabaseConnection, ids: &[i64]) -> Result<Vec<String>> {
    if ids.is_empty() {
        bail!("ids 배열이 비어 있습니다");
    }
    let txn = db.begin().await?;
    let mut names = Vec::new();
    for &id in ids {
        let h = model::load_holding(&txn, id).await?.ok_or_else(|| anyhow!("id={id} 종목이 없습니다"))?;
        holding::Entity::delete_by_id(id).exec(&txn).await?;
        names.push(format!("{} (id={id})", h.name));
    }
    txn.commit().await?;
    Ok(names)
}

#[derive(Debug, Deserialize)]
pub struct HoldingAllocationInput {
    pub id: i64,
    pub asset_class: String,
    /// equity 자산군일 때 주 섹터 이름 (None/빈 문자열이면 미분류)
    #[serde(default)]
    pub sector: Option<String>,
    /// 기존 종목의 주 섹터가 바뀔 때 기록할 사유
    #[serde(default)]
    pub sector_change_reason: Option<String>,
}

/// 보유 종목의 자산군·주 섹터 배분만 일괄 변경한다.
/// 시세·수량·평가액 등 다른 필드는 건드리지 않으며, 주 섹터 변경 시 사유 검증 및 변경 이력 기록 규칙을 지킨다.
pub async fn update_holding_allocations(db: &DatabaseConnection, items: Vec<HoldingAllocationInput>) -> Result<WriteResult> {
    if items.is_empty() {
        bail!("holdings 배열이 비어 있습니다");
    }
    let txn = db.begin().await?;
    let classes = model::load_asset_classes(&txn).await?;
    let sectors = model::load_sectors(&txn).await?;
    let name_of_sector = |id: Option<i64>| id.and_then(|id| sectors.iter().find(|s| s.id == id)).map(|s| s.name.clone());

    let mut ids = Vec::new();
    let mut warnings = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let old = model::load_holding(&txn, item.id)
            .await?
            .ok_or_else(|| anyhow!("holdings[{idx}]: id={} 종목이 없습니다", item.id))?;
        let ac = item.asset_class.trim().to_ascii_lowercase();
        if !classes.iter().any(|a| a.code == ac) {
            bail!(
                "holdings[{idx}] ({}): 존재하지 않는 asset_class '{ac}'. 사용 가능: {}",
                old.name,
                classes.iter().map(|a| a.code.as_str()).collect::<Vec<_>>().join(", ")
            );
        }

        let sector_name = opt_text(item.sector);
        let new_sector_id = if ac == EQUITY {
            match sector_name {
                Some(name) => {
                    let sec = sectors
                        .iter()
                        .find(|s| s.name.eq_ignore_ascii_case(&name))
                        .ok_or_else(|| {
                            anyhow!(
                                "holdings[{idx}] ({}): 존재하지 않는 섹터 '{name}'. 사용 가능한 섹터: {}",
                                old.name,
                                sectors.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")
                            )
                        })?;
                    Some(sec.id)
                }
                None => {
                    warnings.push(format!("{}: 주 섹터가 지정되지 않아 '미분류'로 집계됩니다", old.name));
                    None
                }
            }
        } else {
            if sector_name.is_some() {
                bail!("holdings[{idx}] ({}): 주 섹터는 asset_class가 equity인 종목에만 지정할 수 있습니다", old.name);
            }
            None
        };

        let ts = now();
        if old.sector_id != new_sector_id {
            let reason = opt_text(item.sector_change_reason).ok_or_else(|| {
                anyhow!("holdings[{idx}] ({}): 기존 종목의 주 섹터를 바꾸려면 sector_change_reason(변경 사유)이 필요합니다", old.name)
            })?;
            sector_change::ActiveModel {
                id: NotSet,
                holding_id: Set(old.id),
                holding_name: Set(old.name.clone()),
                from_sector: Set(name_of_sector(old.sector_id)),
                to_sector: Set(name_of_sector(new_sector_id)),
                reason: Set(reason),
                changed_at: Set(ts.clone()),
            }
            .insert(&txn)
            .await?;
        }

        if old.asset_class != ac || old.sector_id != new_sector_id {
            holding::ActiveModel {
                id: Set(old.id),
                asset_class: Set(ac),
                sector_id: Set(new_sector_id),
                updated_at: Set(ts),
                ..Default::default()
            }
            .update(&txn)
            .await?;
        }
        ids.push(old.id);
    }

    warnings.extend(same_stock_warnings(&txn, &ids).await?);
    txn.commit().await?;
    Ok(WriteResult { ids, warnings })
}

// ───────────────────────── 계좌 ─────────────────────────

#[derive(Debug, Default, Deserialize)]
pub struct AccountInput {
    pub id: Option<i64>,
    pub company: Option<String>,
    pub account_number: Option<String>,
    pub account_type: Option<String>,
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

pub async fn upsert_accounts(db: &DatabaseConnection, items: Vec<AccountInput>) -> Result<Vec<i64>> {
    if items.is_empty() {
        bail!("accounts 배열이 비어 있습니다");
    }
    let txn = db.begin().await?;
    let mut ids = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let id = upsert_account(&txn, item).await.with_context(|| format!("accounts[{idx}] 처리 실패"))?;
        ids.push(id);
    }
    txn.commit().await?;
    Ok(ids)
}

/// id가 있으면 그 계좌를, 없으면 (증권회사, 계좌번호)가 같은 계좌를 수정하고, 둘 다 없으면 새로 만든다.
async fn upsert_account<C: ConnectionTrait>(db: &C, input: AccountInput) -> Result<i64> {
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
        id: NotSet,
        company: Set(company),
        account_number: Set(number),
        account_type: Set(account_type.code().to_string()),
        created_at: NotSet,
        updated_at: Set(ts.clone()),
    };
    match existing_id {
        None => {
            active.created_at = Set(ts);
            Ok(active.insert(db).await?.id)
        }
        Some(id) => {
            active.id = Set(id);
            active.update(db).await?;
            Ok(id)
        }
    }
}

/// 종목이 남아 있는 계좌는 지울 수 없다 (먼저 종목의 account_id를 바꾸거나 비운다)
pub async fn delete_accounts(db: &DatabaseConnection, ids: &[i64]) -> Result<Vec<String>> {
    if ids.is_empty() {
        bail!("ids 배열이 비어 있습니다");
    }
    let txn = db.begin().await?;
    let mut deleted = Vec::new();
    for &id in ids {
        let a = model::load_account(&txn, id).await?.ok_or_else(|| anyhow!("id={id} 계좌가 없습니다"))?;
        let used = holding_names_where(&txn, holding::Column::AccountId.eq(id).into()).await?;
        if !used.is_empty() {
            bail!(
                "계좌 '{}'에 종목이 있어 삭제할 수 없습니다: {}. upsert_holdings로 종목의 account_id를 바꾸거나 null로 비우세요",
                a.label(),
                used.join(", ")
            );
        }
        account::Entity::delete_by_id(id).exec(&txn).await?;
        deleted.push(format!("{} (id={id})", a.label()));
    }
    txn.commit().await?;
    Ok(deleted)
}

// ───────────────────────── 시세·환율 ─────────────────────────

#[derive(Debug, Deserialize)]
pub struct PriceInput {
    pub id: Option<i64>,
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

pub async fn update_market_data(db: &DatabaseConnection, input: MarketDataInput) -> Result<MarketDataResult> {
    let txn = db.begin().await?;

    if let Some(date) = &input.valuation_date {
        let date = check_date("valuation_date", date)?;
        settings::ActiveModel { id: Set(1), valuation_date: Set(Some(date)), updated_at: Set(now()), ..Default::default() }
            .update(&txn)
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
        let exists = fx_rate::Entity::find_by_id(currency.clone()).one(&txn).await?.is_some();
        let active = fx_rate::ActiveModel { currency: Set(currency), rate: Set(rate), updated_at: Set(now()) };
        if exists {
            active.update(&txn).await?;
        } else {
            active.insert(&txn).await?;
        }
    }

    let mut updates = Vec::new();
    for (idx, p) in input.prices.unwrap_or_default().into_iter().enumerate() {
        let price = check_non_negative("price", p.price).with_context(|| format!("prices[{idx}]"))?;
        let targets: Vec<Holding> = match (p.id, &p.symbol) {
            (Some(id), _) => vec![
                model::load_holding(&txn, id).await?.ok_or_else(|| anyhow!("prices[{idx}]: id={id} 종목이 없습니다"))?,
            ],
            (None, Some(symbol)) => {
                // symbol은 저장 시 대문자로 정규화된다
                let rows: Vec<Holding> = holding::Entity::find()
                    .filter(holding::Column::Symbol.eq(symbol.trim().to_ascii_uppercase()))
                    .order_by_asc(holding::Column::Id)
                    .all(&txn)
                    .await?
                    .into_iter()
                    .map(Into::into)
                    .collect();
                if rows.is_empty() {
                    bail!("prices[{idx}]: symbol '{symbol}' 종목이 없습니다");
                }
                rows
            }
            (None, None) => bail!("prices[{idx}]: id 또는 symbol이 필요합니다"),
        };
        for h in targets {
            match h.quantity {
                Some(q) => {
                    let mv = q * price;
                    holding::ActiveModel {
                        id: Set(h.id),
                        price: Set(Some(price)),
                        market_value: Set(mv),
                        updated_at: Set(now()),
                        ..Default::default()
                    }
                    .update(&txn)
                    .await?;
                    updates.push(PriceUpdate { id: h.id, name: h.name, price, market_value: Some(mv), status: "updated", message: None });
                }
                None => updates.push(PriceUpdate {
                    id: h.id,
                    name: h.name,
                    price,
                    market_value: None,
                    status: "skipped",
                    message: Some(
                        "수량(quantity)이 없어 가격으로 재평가할 수 없습니다. upsert_holdings로 quantity를 설정하거나 market_value를 직접 수정하세요".into(),
                    ),
                }),
            }
        }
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

pub async fn strategy<C: ConnectionTrait>(db: &C) -> Result<Strategy> {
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
pub async fn target_sum_warnings<C: ConnectionTrait>(db: &C) -> Result<Vec<String>> {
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

#[derive(Debug, Deserialize)]
pub struct AssetClassInput {
    pub code: String,
    pub name: Option<String>,
    pub target_weight: Option<f64>,
    #[serde(default, deserialize_with = "nullable")]
    pub tolerance_pp: Option<Option<f64>>,
    pub sort_order: Option<i64>,
}

async fn upsert_asset_class_in_txn<C: ConnectionTrait>(db: &C, item: AssetClassInput) -> Result<()> {
    let code = item.code.trim().to_ascii_lowercase();
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("asset_class code는 영문 소문자/숫자/_ 만 사용할 수 있습니다 (입력: {})", item.code);
    }
    let existing: Option<AssetClass> = asset_class::Entity::find_by_id(code.clone()).one(db).await?.map(Into::into);
    let is_new = existing.is_none();
    let mut a = match existing {
        Some(a) => a,
        None => AssetClass {
            code: code.clone(),
            name: item.name.clone().ok_or_else(|| anyhow!("새 자산군 '{code}'에는 name이 필요합니다"))?,
            target_weight: 0.0,
            tolerance_pp: None,
            sort_order: asset_class::Entity::find()
                .order_by_desc(asset_class::Column::SortOrder)
                .one(db)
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
        code: Set(a.code),
        name: Set(a.name),
        target_weight: Set(a.target_weight),
        tolerance_pp: Set(a.tolerance_pp),
        sort_order: Set(a.sort_order),
    };
    if is_new {
        active.insert(db).await?;
    } else {
        active.update(db).await?;
    }
    Ok(())
}

async fn delete_asset_class_in_txn<C: ConnectionTrait>(db: &C, raw_code: &str) -> Result<String> {
    let code = raw_code.trim().to_ascii_lowercase();
    if code == EQUITY {
        bail!("equity(주식 위험자산)는 섹터 계산의 기준이라 삭제할 수 없습니다");
    }
    let used = holding_names_where(db, holding::Column::AssetClass.eq(code.as_str()).into()).await?;
    if !used.is_empty() {
        bail!("자산군 '{code}'에 종목이 있어 삭제할 수 없습니다: {}", used.join(", "));
    }
    let res = asset_class::Entity::delete_by_id(code.clone()).exec(db).await?;
    if res.rows_affected == 0 {
        bail!("자산군 '{code}'이(가) 없습니다");
    }
    Ok(code)
}

async fn delete_sector_by_id_in_txn<C: ConnectionTrait>(db: &C, id: i64) -> Result<String> {
    let sec = sector::Entity::find_by_id(id)
        .one(db)
        .await?
        .ok_or_else(|| anyhow!("id={id} 섹터가 없습니다"))?;
    let used = holding_names_where(db, holding::Column::SectorId.eq(sec.id).into()).await?;
    if !used.is_empty() {
        bail!(
            "섹터 '{}'에 종목이 있어 삭제할 수 없습니다: {}. 먼저 종목의 섹터를 변경하세요",
            sec.name,
            used.join(", ")
        );
    }
    sector_group_member::Entity::delete_many()
        .filter(sector_group_member::Column::SectorId.eq(sec.id))
        .exec(db)
        .await?;
    sector::Entity::delete_by_id(sec.id).exec(db).await?;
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
pub async fn save_asset_classes(db: &DatabaseConnection, input: SaveAssetClassesInput) -> Result<SaveAllocationResult> {
    if input.upsert.is_empty() && input.delete.is_empty() {
        bail!("변경할 자산군 항목이 없습니다");
    }
    let txn = db.begin().await?;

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

pub async fn upsert_asset_classes(db: &DatabaseConnection, items: Vec<AssetClassInput>) -> Result<Vec<String>> {
    if items.is_empty() {
        bail!("asset_classes 배열이 비어 있습니다");
    }
    let txn = db.begin().await?;
    for item in items {
        upsert_asset_class_in_txn(&txn, item).await?;
    }
    let warnings = target_sum_warnings(&txn).await?;
    txn.commit().await?;
    Ok(warnings)
}

#[derive(Debug, Deserialize)]
pub struct SectorInput {
    pub name: String,
    pub new_name: Option<String>,
    pub description: Option<String>,
    pub target_weight: Option<f64>,
    #[serde(default, deserialize_with = "nullable")]
    pub max_weight: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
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
pub async fn save_sectors(db: &DatabaseConnection, input: SaveSectorsInput) -> Result<SaveAllocationResult> {
    if input.upsert.is_empty() && input.delete_ids.is_empty() {
        bail!("변경할 섹터 항목이 없습니다");
    }
    let txn = db.begin().await?;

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
                id: Set(updated.id),
                name: Set(format!("__tmp_sector_rename_{}_{}", updated.id, idx)),
                ..Default::default()
            }
            .update(&txn)
            .await?;
        }
    }
    for (_, s) in updates {
        sector::ActiveModel {
            id: Set(s.id),
            name: Set(s.name),
            description: Set(s.description),
            target_weight: Set(s.target_weight),
            max_weight: Set(s.max_weight),
            tolerance_pp: Set(s.tolerance_pp),
            sort_order: Set(s.sort_order),
        }
        .update(&txn)
        .await?;
    }
    for s in inserts {
        sector::ActiveModel {
            id: NotSet,
            name: Set(s.name),
            description: Set(s.description),
            target_weight: Set(s.target_weight),
            max_weight: Set(s.max_weight),
            tolerance_pp: Set(s.tolerance_pp),
            sort_order: Set(s.sort_order),
        }
        .insert(&txn)
        .await?;
    }

    let warnings = target_sum_warnings(&txn).await?;
    txn.commit().await?;
    Ok(SaveAllocationResult { warnings })
}

pub async fn upsert_sectors(db: &DatabaseConnection, items: Vec<SectorInput>) -> Result<Vec<String>> {
    if items.is_empty() {
        bail!("sectors 배열이 비어 있습니다");
    }
    let txn = db.begin().await?;
    for item in items {
        let name = non_empty("name", &item.name)?;
        let existing = find_sector(&txn, &name).await?;
        let is_new = existing.is_none();
        let mut s = match existing {
            Some(s) => s,
            None => Sector {
                id: 0,
                name: name.clone(),
                description: String::new(),
                target_weight: 0.0,
                max_weight: None,
                tolerance_pp: None,
                sort_order: sector::Entity::find()
                    .order_by_desc(sector::Column::SortOrder)
                    .one(&txn)
                    .await?
                    .map_or(0, |m| m.sort_order)
                    + 1,
            },
        };
        if let Some(new_name) = &item.new_name {
            let new_name = non_empty("new_name", new_name)?;
            if let Some(other) = find_sector(&txn, &new_name).await?
                && other.id != s.id
            {
                bail!("섹터 이름 '{new_name}'이(가) 이미 존재합니다");
            }
            s.name = new_name;
        }
        if let Some(d) = item.description {
            s.description = d.trim().to_string();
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
            id: NotSet,
            name: Set(s.name),
            description: Set(s.description),
            target_weight: Set(s.target_weight),
            max_weight: Set(s.max_weight),
            tolerance_pp: Set(s.tolerance_pp),
            sort_order: Set(s.sort_order),
        };
        if is_new {
            active.insert(&txn).await?;
        } else {
            active.id = Set(s.id);
            active.update(&txn).await?;
        }
    }
    let warnings = target_sum_warnings(&txn).await?;
    txn.commit().await?;
    Ok(warnings)
}

#[derive(Debug, Deserialize)]
pub struct SectorGroupInput {
    pub name: String,
    pub new_name: Option<String>,
    pub description: Option<String>,
    pub sectors: Option<Vec<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub target_weight: Option<Option<f64>>,
    #[serde(default, deserialize_with = "nullable")]
    pub max_weight: Option<Option<f64>>,
}

pub async fn upsert_sector_groups(db: &DatabaseConnection, items: Vec<SectorGroupInput>) -> Result<()> {
    if items.is_empty() {
        bail!("sector_groups 배열이 비어 있습니다");
    }
    let txn = db.begin().await?;
    for item in items {
        let name = non_empty("name", &item.name)?;
        let groups = model::load_sector_groups(&txn).await?;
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
            id: NotSet,
            name: Set(g.name),
            description: Set(g.description),
            target_weight: Set(g.target_weight),
            max_weight: Set(g.max_weight),
        };
        let gid = if is_new {
            active.insert(&txn).await?.id
        } else {
            active.id = Set(g.id);
            active.update(&txn).await?.id
        };
        if let Some(members) = item.sectors {
            sector_group_member::Entity::delete_many()
                .filter(sector_group_member::Column::GroupId.eq(gid))
                .exec(&txn)
                .await?;
            let mut sector_ids: Vec<i64> = Vec::new();
            for m in members {
                let id = require_sector(&txn, &m).await?.id;
                if !sector_ids.contains(&id) {
                    sector_ids.push(id);
                }
            }
            for sector_id in sector_ids {
                sector_group_member::ActiveModel { group_id: Set(gid), sector_id: Set(sector_id) }.insert(&txn).await?;
            }
        }
    }
    txn.commit().await?;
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

pub async fn delete_strategy_items(db: &DatabaseConnection, input: DeleteStrategyInput) -> Result<Vec<String>> {
    let txn = db.begin().await?;
    let mut deleted = Vec::new();

    for name in &input.sector_groups {
        let group = model::load_sector_groups(&txn)
            .await?
            .into_iter()
            .find(|g| g.name.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| anyhow!("섹터 그룹 '{name}'이(가) 없습니다"))?;
        sector_group_member::Entity::delete_many()
            .filter(sector_group_member::Column::GroupId.eq(group.id))
            .exec(&txn)
            .await?;
        sector_group::Entity::delete_by_id(group.id).exec(&txn).await?;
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

#[derive(Debug, Default, Deserialize)]
pub struct SettingsInput {
    pub title: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub valuation_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub strategy_revised_at: Option<Option<String>>,
    pub single_holding_max_weight: Option<f64>,
    pub holding_buy_stop_pp: Option<f64>,
    pub holding_rebalance_pp: Option<f64>,
    pub rebalance_band_pp: Option<f64>,
    pub notes: Option<String>,
}

pub async fn update_settings(db: &DatabaseConnection, input: SettingsInput) -> Result<Settings> {
    let txn = db.begin().await?;
    let mut s = model::load_settings(&txn).await?;
    if let Some(t) = &input.title {
        s.title = non_empty("title", t)?;
    }
    if let Some(d) = input.valuation_date {
        s.valuation_date = opt_text(d).map(|d| check_date("valuation_date", &d)).transpose()?;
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
        id: Set(1),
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
    .update(&txn)
    .await?;
    txn.commit().await?;
    Ok(saved.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDb {
        path: PathBuf,
        db: DatabaseConnection,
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

        // 새 자산군(현물) 추가 + 기존 비중 변경 + 빈 자산군(gold) 삭제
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

        // equity 삭제는 거부되어야 한다
        let err = save_asset_classes(
            &tmp.db,
            SaveAssetClassesInput { upsert: vec![], delete: vec!["equity".into()] },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("equity"));
    }

    #[tokio::test]
    async fn save_sectors_supports_rename_swap_add_and_delete_guard() {
        let tmp = TempDb::new().await;

        // 섹터 2개 생성
        let res = save_sectors(
            &tmp.db,
            SaveSectorsInput {
                upsert: vec![
                    SectorSaveInput { id: None, name: "AI".into(), description: Some("인공지능".into()), target_weight: Some(60.0), max_weight: Some(Some(70.0)), tolerance_pp: Some(None), sort_order: Some(1) },
                    SectorSaveInput { id: None, name: "Energy".into(), description: Some("에너지".into()), target_weight: Some(40.0), max_weight: Some(None), tolerance_pp: Some(Some(3.0)), sort_order: Some(2) },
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

        // 종목을 AI 섹터에 배정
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

        // 두 섹터의 이름을 맞바꾸고 새 섹터 추가 (UNIQUE 충돌 없이 통과해야 함)
        save_sectors(
            &tmp.db,
            SaveSectorsInput {
                upsert: vec![
                    SectorSaveInput { id: Some(id_ai), name: "Energy".into(), description: None, target_weight: Some(50.0), max_weight: None, tolerance_pp: None, sort_order: Some(1) },
                    SectorSaveInput { id: Some(id_energy), name: "AI".into(), description: None, target_weight: Some(30.0), max_weight: None, tolerance_pp: None, sort_order: Some(2) },
                    SectorSaveInput { id: None, name: "Bio".into(), description: Some("바이오".into()), target_weight: Some(20.0), max_weight: Some(None), tolerance_pp: Some(None), sort_order: Some(3) },
                ],
                delete_ids: vec![],
            },
        )
        .await
        .expect("이름 맞바꾸기 + 추가 성공");

        // 종목이 남아있는 섹터(id_ai)는 삭제 거부, 빈 섹터(id_energy)는 삭제 성공
        let err = save_sectors(&tmp.db, SaveSectorsInput { upsert: vec![], delete_ids: vec![id_ai] }).await.unwrap_err();
        assert!(err.to_string().contains("NVIDIA"));

        let del_res = save_sectors(&tmp.db, SaveSectorsInput { upsert: vec![], delete_ids: vec![id_energy] })
            .await
            .expect("빈 섹터 삭제 성공");
        assert!(del_res.warnings.iter().any(|w| w.contains("주 섹터"))); // 합계 70% 경고
    }

    #[tokio::test]
    async fn update_holding_allocations_logs_sector_changes_and_preserves_market_value() {
        let tmp = TempDb::new().await;
        save_sectors(
            &tmp.db,
            SaveSectorsInput {
                upsert: vec![
                    SectorSaveInput { id: None, name: "AI".into(), description: None, target_weight: Some(50.0), max_weight: None, tolerance_pp: None, sort_order: Some(1) },
                    SectorSaveInput { id: None, name: "Bio".into(), description: None, target_weight: Some(50.0), max_weight: None, tolerance_pp: None, sort_order: Some(2) },
                ],
                delete_ids: vec![],
            },
        )
        .await
        .unwrap();

        // quantity*price != market_value인 행을 직접 생성해 market_value 보존 여부 검증
        let inserted = holding::ActiveModel {
            id: NotSet,
            name: Set("테스트채권형ETF".into()),
            symbol: Set(Some("TEST".into())),
            owner: Set("가족".into()),
            account_id: Set(None),
            asset_class: Set("equity".into()),
            sector_id: Set(None),
            currency: Set("KRW".into()),
            quantity: Set(Some(10.0)),
            price: Set(Some(100.0)),
            market_value: Set(1_234_567.0),
            target_weight: Set(None),
            exposures: Set("[]".into()),
            strategy_tags: Set("[]".into()),
            note: Set(None),
            cost_basis: Set(None),
            purchase_amount: Set(None),
            unrealized_gain: Set(None),
            return_rate: Set(None),
            created_at: Set(now()),
            updated_at: Set(now()),
        }
        .insert(&tmp.db)
        .await
        .unwrap();

        // 사유 없이 섹터를 지정하면 실패
        assert!(
            update_holding_allocations(
                &tmp.db,
                vec![HoldingAllocationInput { id: inserted.id, asset_class: "equity".into(), sector: Some("AI".into()), sector_change_reason: None }],
            )
            .await
            .is_err()
        );

        // 사유와 함께 섹터 지정 → 이력 기록 + market_value 그대로 유지
        update_holding_allocations(
            &tmp.db,
            vec![HoldingAllocationInput {
                id: inserted.id,
                asset_class: "equity".into(),
                sector: Some("AI".into()),
                sector_change_reason: Some("초기 섹터 분류".into()),
            }],
        )
        .await
        .expect("초기 섹터 분류 성공");

        let h = model::load_holding(&tmp.db, inserted.id).await.unwrap().unwrap();
        assert!((h.market_value - 1_234_567.0).abs() < 1e-6);
        assert!(h.sector_id.is_some());

        // equity -> bond로 변경 시 섹터 해제 및 이력 기록
        update_holding_allocations(
            &tmp.db,
            vec![HoldingAllocationInput {
                id: inserted.id,
                asset_class: "bond".into(),
                sector: None,
                sector_change_reason: Some("채권 대분류로 이동".into()),
            }],
        )
        .await
        .expect("채권 이동 성공");

        let h2 = model::load_holding(&tmp.db, inserted.id).await.unwrap().unwrap();
        assert_eq!(h2.asset_class, "bond");
        assert_eq!(h2.sector_id, None);
        assert!((h2.market_value - 1_234_567.0).abs() < 1e-6);

        let changes = model::load_sector_changes(&tmp.db, Some(inserted.id), 10).await.unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].from_sector.as_deref(), Some("AI"));
        assert_eq!(changes[0].to_sector, None);
        assert_eq!(changes[1].from_sector, None);
        assert_eq!(changes[1].to_sector.as_deref(), Some("AI"));
    }
}
