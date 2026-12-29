//! 도메인 구조체와 전체 포트폴리오 로딩.
//!
//! SeaORM 엔티티(entity/*)를 계산·응답에 쓰기 좋은 형태로 바꾼다.
//! 같은 구조체를 MCP(JSON, snake_case)와 GraphQL(camelCase) 응답에 함께 쓴다.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result};
use async_graphql::{Enum, SimpleObject};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::{Deserialize, Serialize};

use crate::portfolio_db::PortfolioDb;
use crate::entity::{
    account, asset_class, fx_rate, holding, sector, sector_change, sector_group, sector_group_member, settings, stock,
    stock_sector_allocation,
};

pub(crate) fn fingerprint(input: &impl Serialize) -> Result<String> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let digest = ring::digest::digest(&ring::digest::SHA256, &serde_json::to_vec(input)?);
    Ok(URL_SAFE_NO_PAD.encode(digest.as_ref()))
}

pub const EQUITY: &str = "equity";
pub const SECTOR_WEIGHT_EPSILON: f64 = 1e-8;
pub const HOLDING_EPSILON: f64 = 1e-9;

/// 수량을 모르는 평가액 잔고와 가격이 없는 수량 잔고도 실제 보유분이다.
pub fn has_balance(quantity: Option<f64>, market_value: f64) -> bool {
    market_value.abs() > HOLDING_EPSILON || quantity.is_some_and(|q| q.abs() > HOLDING_EPSILON)
}

/// 포트폴리오 설정과 한도 규칙
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct Settings {
    pub title: String,
    pub base_currency: String,
    /// 평가 기준일 (YYYY-MM-DD)
    pub valuation_date: Option<String>,
    /// 자산배분 전략 개정일 (YYYY-MM-DD)
    pub strategy_revised_at: Option<String>,
    /// 조회 범위 전체 대비 단일 종목 비중 상한(%)
    pub single_holding_max_weight: f64,
    /// 종목 목표 대비 초과 시 신규 매수 중단 검토(%p)
    pub holding_buy_stop_pp: f64,
    /// 종목 목표 대비 초과 시 리밸런싱 검토(%p)
    pub holding_rebalance_pp: f64,
    /// 자산군·섹터 기본 허용 범위(%p)
    pub rebalance_band_pp: f64,
    /// 전략 원칙·점검 규칙 (markdown)
    pub notes: String,
    pub updated_at: String,
}

impl From<settings::Model> for Settings {
    fn from(m: settings::Model) -> Self {
        Self {
            title: m.title,
            base_currency: m.base_currency,
            valuation_date: m.valuation_date,
            strategy_revised_at: m.strategy_revised_at,
            single_holding_max_weight: m.single_holding_max_weight,
            holding_buy_stop_pp: m.holding_buy_stop_pp,
            holding_rebalance_pp: m.holding_rebalance_pp,
            rebalance_band_pp: m.rebalance_band_pp,
            notes: m.notes,
            updated_at: m.updated_at,
        }
    }
}

/// 통화별 환율 (1 단위당 KRW)
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct FxRate {
    pub currency: String,
    pub rate: f64,
    pub updated_at: String,
}

impl From<fx_rate::Model> for FxRate {
    fn from(m: fx_rate::Model) -> Self {
        Self { currency: m.currency, rate: m.rate, updated_at: m.updated_at }
    }
}

/// Level 1 자산군 목표
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct AssetClass {
    pub code: String,
    pub name: String,
    /// 조회 범위 전체 대비 목표(%)
    pub target_weight: f64,
    /// 허용 범위(%p). 없으면 settings.rebalance_band_pp
    pub tolerance_pp: Option<f64>,
    pub sort_order: i64,
}

impl From<asset_class::Model> for AssetClass {
    fn from(m: asset_class::Model) -> Self {
        Self {
            code: m.code,
            name: m.name,
            target_weight: m.target_weight,
            tolerance_pp: m.tolerance_pp,
            sort_order: m.sort_order,
        }
    }
}

/// Level 2 섹터 목표
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct Sector {
    pub id: i64,
    pub name: String,
    pub description: String,
    /// 비교 탭 순서대로 나열한 상장 ETF 코드
    pub benchmark_etfs: Vec<String>,
    /// 위험자산 내 목표(%)
    pub target_weight: f64,
    /// 위험자산 내 점검 상한(%)
    pub max_weight: Option<f64>,
    pub tolerance_pp: Option<f64>,
    pub sort_order: i64,
}

impl TryFrom<sector::Model> for Sector {
    type Error = anyhow::Error;

    fn try_from(m: sector::Model) -> Result<Self> {
        Ok(Self {
            id: m.id,
            name: m.name,
            description: m.description,
            benchmark_etfs: serde_json::from_str(&m.benchmark_etfs).context("섹터의 ETF 목록 형식 오류")?,
            target_weight: m.target_weight,
            max_weight: m.max_weight,
            tolerance_pp: m.tolerance_pp,
            sort_order: m.sort_order,
        })
    }
}

/// 섹터 합산 점검 그룹
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct SectorGroup {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub target_weight: Option<f64>,
    pub max_weight: Option<f64>,
    /// 구성 섹터 이름
    pub sectors: Vec<String>,
}

/// 계좌 종류. DB·MCP에서는 snake_case 코드(general, isa, ...)를 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum AccountType {
    /// 종합(위탁) 계좌
    General,
    /// ISA (개인종합자산관리계좌)
    Isa,
    /// 연금저축
    PensionSavings,
    /// CMA
    Cma,
    /// 금거래 (KRX 금현물)
    Gold,
}

impl AccountType {
    pub const ALL: [Self; 5] = [Self::General, Self::Isa, Self::PensionSavings, Self::Cma, Self::Gold];

    /// DB에 저장하는 코드
    pub fn code(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Isa => "isa",
            Self::PensionSavings => "pension_savings",
            Self::Cma => "cma",
            Self::Gold => "gold",
        }
    }

    /// 표시 이름
    pub fn label(self) -> &'static str {
        match self {
            Self::General => "종합",
            Self::Isa => "ISA",
            Self::PensionSavings => "연금저축",
            Self::Cma => "CMA",
            Self::Gold => "금거래",
        }
    }

    /// 코드 또는 표시 이름(대소문자 무시)으로 찾는다. 예: "pension_savings", "연금저축"
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        Self::ALL.into_iter().find(|t| t.code().eq_ignore_ascii_case(s) || t.label().eq_ignore_ascii_case(s))
    }
}

/// 증권 계좌
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct Account {
    pub id: i64,
    /// 가족 통합 조회 시 이 계좌를 보유한 Google 계정
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portfolio_owner: Option<String>,
    /// 증권회사
    pub company: String,
    /// 계좌번호
    pub account_number: String,
    pub account_type: AccountType,
    /// 계좌 종류 표시 이름 (종합, ISA, 연금저축, CMA, 금거래)
    pub account_type_name: String,
    pub updated_at: String,
    /// 마지막 보유종목 반영 시각 또는 웹에서 가져온 엑셀의 기준 시각 (UTC)
    pub last_synced_at: Option<String>,
}

impl Account {
    /// "미래에셋증권 ISA 123-45-678901"
    pub fn label(&self) -> String {
        let label = format!("{} {} {}", self.company, self.account_type_name, self.account_number);
        match &self.portfolio_owner {
            Some(email) => format!("{email} · {label}"),
            None => label,
        }
    }
}

impl TryFrom<account::Model> for Account {
    type Error = anyhow::Error;

    fn try_from(m: account::Model) -> Result<Self> {
        let account_type = AccountType::parse(&m.account_type)
            .with_context(|| format!("accounts.id={}: 알 수 없는 account_type '{}'", m.id, m.account_type))?;
        Ok(Self {
            id: m.id,
            company: m.company,
            account_number: m.account_number,
            account_type,
            account_type_name: account_type.label().to_string(),
            portfolio_owner: None,
            updated_at: m.updated_at,
            last_synced_at: m.last_synced_at,
        })
    }
}

/// 종목 평가액과 전체 기준 목표 비중에서 섹터에 배정하는 몫
#[derive(Debug, Clone, Deserialize, Serialize, SimpleObject)]
#[serde(deny_unknown_fields)]
pub struct SectorAllocation {
    pub sector: String,
    /// 종목 내 기여 비중 (%)
    pub weight: f64,
}

pub type SectorWeights = BTreeMap<i64, f64>;

pub fn named_sector_allocations(weights: &SectorWeights, sectors: &[Sector]) -> Vec<SectorAllocation> {
    let mut allocations: Vec<_> = weights
        .iter()
        .filter_map(|(&id, &weight)| {
            sectors.iter().find(|s| s.id == id).map(|s| SectorAllocation { sector: s.name.clone(), weight })
        })
        .collect();
    // 동률은 원장 내 섹터 ID 순서로 유지한다.
    allocations.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    allocations
}

pub fn unclassified_sector_weight(weights: &SectorWeights) -> f64 {
    let remaining = 100.0 - weights.values().sum::<f64>();
    if remaining > SECTOR_WEIGHT_EPSILON { remaining } else { 0.0 }
}

/// 저장 시 원본 단위, 포트폴리오 조회 시 대표 종목 단위로 사용한다.
#[derive(Debug, Clone, Serialize)]
pub struct Stock {
    pub family_only: bool,
    pub id: i64,
    pub name: String,
    pub symbol: Option<String>,
    pub parent_id: Option<i64>,
    pub display_name: Option<String>,
    pub asset_class: String,
    pub sector_weights: SectorWeights,
    pub target_weight: Option<f64>,
    pub exposures: Vec<String>,
    pub strategy_tags: Vec<String>,
    pub note: Option<String>,
    pub updated_at: String,
}

impl From<(stock::Model, crate::stock_catalog::Identity)> for Stock {
    fn from((m, identity): (stock::Model, crate::stock_catalog::Identity)) -> Self {
        let tags = |raw: &str| serde_json::from_str::<Vec<String>>(raw).unwrap_or_default();
        Self {
            family_only: m.family_only,
            exposures: tags(&m.exposures),
            strategy_tags: tags(&m.strategy_tags),
            id: m.id,
            name: identity.name,
            symbol: identity.symbol,
            parent_id: identity.parent_id,
            display_name: identity.display_name,
            asset_class: m.asset_class,
            sector_weights: SectorWeights::new(),
            target_weight: m.target_weight,
            note: m.note,
            updated_at: m.updated_at,
        }
    }
}

impl Stock {
    pub fn effective_id(&self) -> i64 {
        self.parent_id.unwrap_or(self.id)
    }

    /// 원본 표기를 먼저 찾고, 거래소 접미사만 다른 경우 후보가 하나일 때만 선택한다.
    pub fn by_symbol<'a>(stocks: &'a [Self], symbol: &str) -> Option<&'a Self> {
        if let Some(exact) = stocks.iter().find(|s| s.symbol.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(symbol))) {
            return Some(exact);
        }
        let key = crate::research::canonical_symbol(symbol);
        let mut matches = stocks.iter().filter(|s| s.symbol.as_deref().is_some_and(|x| crate::research::canonical_symbol(x) == key));
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    pub fn sector_fraction(&self, sector_id: i64) -> f64 {
        self.sector_weights.get(&sector_id).copied().unwrap_or_default() / 100.0
    }
}

/// 내부 계산용 보유 잔고 원장 (계좌별 1행; 응답에는 summary::HoldingView를 쓴다)
#[derive(Debug, Clone, Serialize)]
pub struct Holding {
    /// 통합 조회에서 사용하는 원장별 환율
    pub member_fx: Option<f64>,
    pub id: i64,
    pub stock_id: i64,
    pub owner: String,
    /// None = 계좌 미지정
    pub account_id: Option<i64>,
    pub currency: String,
    pub quantity: Option<f64>,
    pub price: Option<f64>,
    pub market_value: f64,
    pub cost_basis: Option<f64>,
    pub purchase_amount: Option<f64>,
    pub unrealized_gain: Option<f64>,
    pub return_rate: Option<f64>,
    pub updated_at: String,
}

impl From<holding::Model> for Holding {
    fn from(m: holding::Model) -> Self {
        Self {
            member_fx: None,
            id: m.id,
            stock_id: m.stock_id,
            owner: m.owner,
            account_id: m.account_id,
            currency: m.currency,
            quantity: m.quantity,
            price: m.price,
            market_value: m.market_value,
            cost_basis: m.cost_basis,
            purchase_amount: m.purchase_amount,
            unrealized_gain: m.unrealized_gain,
            return_rate: m.return_rate,
            updated_at: m.updated_at,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SectorAllocationChange {
    pub from: Vec<SectorAllocation>,
    pub to: Vec<SectorAllocation>,
}

/// 종목 섹터 비중 변경 이력
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct SectorChange {
    pub id: i64,
    pub stock_id: i64,
    pub stock_name: String,
    pub from_sector: Option<String>,
    pub to_sector: Option<String>,
    pub from_sector_allocations: Vec<SectorAllocation>,
    pub to_sector_allocations: Vec<SectorAllocation>,
    pub reason: String,
    /// UTC (YYYY-MM-DD HH:MM:SS)
    pub changed_at: String,
}

impl TryFrom<sector_change::Model> for SectorChange {
    type Error = anyhow::Error;

    fn try_from(m: sector_change::Model) -> Result<Self> {
        let legacy = |sector: &Option<String>| {
            sector.iter().map(|name| SectorAllocation { sector: name.clone(), weight: 100.0 }).collect()
        };
        let allocations = match &m.allocation_details {
            Some(details) => serde_json::from_str(details)?,
            None => SectorAllocationChange { from: legacy(&m.from_sector), to: legacy(&m.to_sector) },
        };
        Ok(Self {
            id: m.id,
            stock_id: m.stock_id,
            stock_name: m.stock_name,
            from_sector: m.from_sector,
            to_sector: m.to_sector,
            from_sector_allocations: allocations.from,
            to_sector_allocations: allocations.to,
            reason: m.reason,
            changed_at: m.changed_at,
        })
    }
}

/// 계산에 필요한 전체 데이터 (규모가 작아 매번 통째로 읽는다)
#[derive(Debug, Clone, Serialize)]
pub struct Portfolio {
    pub settings: Settings,
    pub fx_rates: Vec<FxRate>,
    pub asset_classes: Vec<AssetClass>,
    pub sectors: Vec<Sector>,
    pub sector_groups: Vec<SectorGroup>,
    pub accounts: Vec<Account>,
    pub stocks: Vec<Stock>,
    pub holdings: Vec<Holding>,
}

impl Portfolio {
    pub(crate) fn resolve_stocks(&mut self) {
        resolve_stocks(&mut self.stocks, &mut self.holdings);
    }

    pub fn fx(&self, currency: &str) -> Option<f64> {
        self.fx_rates.iter().find(|f| f.currency == currency).map(|f| f.rate)
    }

    pub fn sector(&self, id: i64) -> Option<&Sector> {
        self.sectors.iter().find(|s| s.id == id)
    }

    pub fn asset_class(&self, code: &str) -> Option<&AssetClass> {
        self.asset_classes.iter().find(|a| a.code == code)
    }

    pub fn account(&self, id: i64) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn stock(&self, id: i64) -> Option<&Stock> {
        self.stocks.iter().find(|s| s.id == id)
    }
}

pub async fn load_settings<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Settings> {
    let m = settings::Entity::find_by_id(db.id).one(&db.conn).await?.context("settings 행이 없습니다")?;
    Ok(m.into())
}

pub async fn load_fx_rates<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Vec<FxRate>> {
    let mut rates: Vec<FxRate> = fx_rate::Entity::find().filter(fx_rate::Column::PortfolioId.eq(db.id)).all(&db.conn).await?.into_iter().map(Into::into).collect();
    // KRW를 맨 앞에, 나머지는 통화 코드 순
    rates.sort_by(|a, b| (a.currency != "KRW", &a.currency).cmp(&(b.currency != "KRW", &b.currency)));
    Ok(rates)
}

pub async fn load_asset_classes<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Vec<AssetClass>> {
    Ok(asset_class::Entity::find().filter(asset_class::Column::PortfolioId.eq(db.id))
        .order_by_asc(asset_class::Column::SortOrder)
        .order_by_asc(asset_class::Column::Code)
        .all(&db.conn)
        .await?
        .into_iter()
        .map(Into::into)
        .collect())
}

pub async fn load_sectors<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Vec<Sector>> {
    sector::Entity::find().filter(sector::Column::PortfolioId.eq(db.id))
        .order_by_asc(sector::Column::SortOrder)
        .order_by_asc(sector::Column::Id)
        .all(&db.conn)
        .await?
        .into_iter()
        .map(TryInto::try_into)
        .collect()
}

pub async fn load_sector_groups<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Vec<SectorGroup>> {
    let groups = sector_group::Entity::find().filter(sector_group::Column::PortfolioId.eq(db.id)).order_by_asc(sector_group::Column::Id).all(&db.conn).await?;
    let members = sector_group_member::Entity::find().filter(sector_group_member::Column::PortfolioId.eq(db.id)).all(&db.conn).await?;
    let sectors = load_sectors(db).await?; // sort_order 순
    Ok(groups
        .into_iter()
        .map(|g| SectorGroup {
            sectors: sectors
                .iter()
                .filter(|s| members.iter().any(|m| m.group_id == g.id && m.sector_id == s.id))
                .map(|s| s.name.clone())
                .collect(),
            id: g.id,
            name: g.name,
            description: g.description,
            target_weight: g.target_weight,
            max_weight: g.max_weight,
        })
        .collect())
}

pub async fn load_accounts<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Vec<Account>> {
    account::Entity::find().filter(account::Column::PortfolioId.eq(db.id))
        .order_by_asc(account::Column::Id)
        .all(&db.conn)
        .await?
        .into_iter()
        .map(TryInto::try_into)
        .collect()
}

pub async fn load_account<C: ConnectionTrait>(db: &PortfolioDb<C>, id: i64) -> Result<Option<Account>> {
    account::Entity::find_by_id((db.id, id)).one(&db.conn).await?.map(TryInto::try_into).transpose()
}

pub async fn load_stock<C: ConnectionTrait>(db: &PortfolioDb<C>, id: i64) -> Result<Option<Stock>> {
    let Some(row) = crate::stock_catalog::rows(db, Some(id)).await?.pop() else {
        return Ok(None);
    };
    let mut stock: Stock = row.into();
    stock.sector_weights = stock_sector_allocation::Entity::find()
        .filter(stock_sector_allocation::Column::PortfolioId.eq(db.id))
        .filter(stock_sector_allocation::Column::StockId.eq(id))
        .all(&db.conn)
        .await?
        .into_iter()
        .map(|a| (a.sector_id, a.weight))
        .collect();
    Ok(Some(stock))
}

pub async fn load_stocks<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Vec<Stock>> {
    let rows = crate::stock_catalog::rows(db, None).await?;
    let mut allocations = HashMap::<i64, SectorWeights>::new();
    for a in stock_sector_allocation::Entity::find()
        .filter(stock_sector_allocation::Column::PortfolioId.eq(db.id))
        .all(&db.conn)
        .await?
    {
        allocations.entry(a.stock_id).or_default().insert(a.sector_id, a.weight);
    }
    Ok(rows.into_iter().map(|row| {
        let mut stock: Stock = row.into();
        stock.sector_weights = allocations.remove(&stock.id).unwrap_or_default();
        stock
    }).collect())
}

pub async fn load_holding<C: ConnectionTrait>(db: &PortfolioDb<C>, id: i64) -> Result<Option<Holding>> {
    Ok(holding::Entity::find_by_id((db.id, id)).one(&db.conn).await?.map(Into::into))
}

pub async fn load_holdings<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Vec<Holding>> {
    Ok(holding::Entity::find().filter(holding::Column::PortfolioId.eq(db.id))
        .order_by_asc(holding::Column::Id)
        .all(&db.conn)
        .await?
        .into_iter()
        .map(Into::into)
        .collect())
}

pub async fn load_sector_changes<C: ConnectionTrait>(db: &PortfolioDb<C>, stock_id: Option<i64>, limit: u64) -> Result<Vec<SectorChange>> {
    let mut query = sector_change::Entity::find().filter(sector_change::Column::PortfolioId.eq(db.id)).order_by_desc(sector_change::Column::Id);
    if let Some(id) = stock_id {
        query = query.filter(sector_change::Column::StockId.eq(id));
    }
    query.limit(limit).all(&db.conn).await?.into_iter().map(TryInto::try_into).collect()
}

pub async fn load_portfolio<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Portfolio> {
    let mut portfolio = load_raw_portfolio(db).await?;
    portfolio.resolve_stocks();
    // 가족 전용 분류에 연결된 빈 잔고는 원장에 보존하되 개인 계좌별 건수에서도 제외한다.
    let hidden: HashSet<_> = portfolio.stocks.iter().filter(|s| s.family_only).map(|s| s.id).collect();
    if !hidden.is_empty() {
        portfolio.stocks.retain(|s| !s.family_only);
        portfolio.holdings.retain(|h| !hidden.contains(&h.stock_id));
    }
    Ok(portfolio)
}

/// 원본 종목과 계좌별 잔고는 그대로 두고 조회용 사본에만 대표 종목과 표시명을 적용한다.
pub(crate) fn resolve_stocks(stocks: &mut Vec<Stock>, holdings: &mut [Holding]) {
    let parents: HashMap<_, _> = stocks.iter().filter_map(|s| Some((s.id, s.parent_id?))).collect();
    for holding in holdings {
        if let Some(&parent) = parents.get(&holding.stock_id) {
            holding.stock_id = parent;
        }
    }
    stocks.retain(|s| s.parent_id.is_none());
    for stock in stocks {
        if let Some(display_name) = &stock.display_name {
            stock.name.clone_from(display_name);
        }
    }
}

/// 가족 잔고 매칭을 위해 연결된 원본명과 가족 전용 분류까지 포함한다. 조회 전 resolve_stocks를 호출한다.
pub(crate) async fn load_raw_portfolio<C: ConnectionTrait>(db: &PortfolioDb<C>) -> Result<Portfolio> {
    Ok(Portfolio {
        settings: load_settings(db).await?,
        fx_rates: load_fx_rates(db).await?,
        asset_classes: load_asset_classes(db).await?,
        sectors: load_sectors(db).await?,
        sector_groups: load_sector_groups(db).await?,
        accounts: load_accounts(db).await?,
        stocks: load_stocks(db).await?,
        holdings: load_holdings(db).await?,
    })
}

pub async fn load_snapshot(db: &PortfolioDb) -> Result<Portfolio> {
    let txn = db.begin().await?;
    let portfolio = load_portfolio(&txn).await?;
    txn.commit().await?;
    Ok(portfolio)
}
