//! 현재 비중·목표 대비 차이·경고 계산.
//!
//! 모든 금액은 KRW(원 단위 반올림), 비중은 %(소수 둘째 자리 반올림)로 내보낸다.
//! 섹터 목표 금액은 문서의 공식을 따른다:
//!   조회 범위 전체 평가액 × 위험자산 목표 비중 × 해당 섹터 목표 비중

use std::collections::{BTreeMap, HashMap};

use async_graphql::{Enum, SimpleObject};
use serde::Serialize;

use crate::model::{self, Account, AccountType, EQUITY, FxRate, Holding, Portfolio, SectorAllocation, Settings, Stock};

// `+ 0.0`: 빈 합계(-0.0)가 "-0"으로 표시되지 않도록 정규화
fn krw(x: f64) -> f64 {
    x.round() + 0.0
}

fn pct(x: f64) -> f64 {
    (x * 100.0).round() / 100.0 + 0.0
}

/// 1234567.4 -> "1,234,567"
fn won(x: f64) -> String {
    let n = krw(x) as i64;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn ratio(part: f64, whole: f64) -> f64 {
    if whole.abs() < f64::EPSILON { 0.0 } else { part / whole * 100.0 + 0.0 }
}

const EPS: f64 = 1e-9;

/// 목표 대비 상태
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// 허용 범위 안
    Ok,
    /// 목표 + 허용 범위 초과
    Over,
    /// 목표 − 허용 범위 미달
    Under,
    /// 점검 상한 초과
    OverMax,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum AlertLevel {
    Critical,
    Warning,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum AlertScope {
    AssetClass,
    Sector,
    SectorGroup,
    Holding,
    Config,
}

fn status(current: f64, target: Option<f64>, tolerance: f64, max: Option<f64>) -> Status {
    if max.is_some_and(|m| current > m + EPS) {
        return Status::OverMax;
    }
    match target {
        Some(t) if current - t > tolerance + EPS => Status::Over,
        Some(t) if t - current > tolerance + EPS => Status::Under,
        _ => Status::Ok,
    }
}

fn stock_status(s: &Settings, raw_weight: f64, held: bool, target: Option<f64>) -> Status {
    if pct(raw_weight) > s.single_holding_max_weight + EPS {
        return Status::OverMax;
    }
    let Some(target) = target else {
        return Status::Ok;
    };
    let diff = pct(raw_weight - pct(target));
    if diff >= s.holding_rebalance_pp {
        Status::OverMax
    } else if diff >= s.holding_buy_stop_pp {
        Status::Over
    } else if target > EPS && (!held || pct(pct(target) - raw_weight) >= s.holding_buy_stop_pp) {
        Status::Under
    } else {
        Status::Ok
    }
}

/// 종목(모니터링 · 분류 · 목표 관리, 1종목 1행). 모든 계좌의 보유분을 합산하며 미보유 종목도 포함한다.
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct StockView {
    pub id: i64,
    pub name: String,
    pub symbol: Option<String>,
    pub asset_class: String,
    pub asset_class_name: String,
    /// 가장 큰 비중을 가진 섹터 (기존 API 호환)
    pub sector: Option<String>,
    pub sector_allocations: Vec<SectorAllocation>,
    /// 보유 여부 (연결된 보유 행이 1건 이상이고 평가액/수량이 0보다 큼)
    pub held: bool,
    /// 연결된 계좌별 보유 행 수 (0이면 미보유 모니터링 종목)
    pub holding_count: i64,
    /// 연결된 보유 행 id 목록 (평가액 내림차순)
    pub holding_ids: Vec<i64>,
    /// 보유 계좌 표시 이름 목록 (중복 제거)
    pub accounts: Vec<String>,
    /// 합산 원화 평가액 (미보유면 0)
    pub value_krw: f64,
    /// 조회 범위 전체 대비 현재 비중(%)
    pub weight: f64,
    /// 주식 위험자산 내 비중(%) — equity 자산군만
    pub weight_in_equity: Option<f64>,
    /// Level 3 종목 목표 비중 (조회 범위 전체 대비 %)
    pub target_weight: Option<f64>,
    /// 종목 목표 금액 (= 조회 범위 전체 × 종목 목표 비중)
    pub target_value: Option<f64>,
    /// 목표 금액 − 현재 평가액 (양수면 부족/매수 여력, 음수면 초과)
    pub gap_value: Option<f64>,
    /// 현재 비중 − 종목 목표 비중 (%p)
    pub diff_pp: Option<f64>,
    pub status: Status,
    pub exposures: Vec<String>,
    pub strategy_tags: Vec<String>,
    pub note: Option<String>,
    pub updated_at: String,
}

/// 보유 잔고(계좌별 한 행) + 환산 금액·비중
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct HoldingView {
    pub id: i64,
    /// 소속 종목 id (stocks.id)
    pub stock_id: i64,
    pub name: String,
    pub symbol: Option<String>,
    pub owner: String,
    /// 보유 계좌 id. null = 계좌 미지정
    pub account_id: Option<i64>,
    /// 계좌 표시 이름 (증권회사 종류 계좌번호)
    pub account: Option<String>,
    pub account_type: Option<AccountType>,
    pub asset_class: String,
    pub asset_class_name: String,
    /// 가장 큰 비중을 가진 섹터 (기존 API 호환)
    pub sector: Option<String>,
    pub sector_allocations: Vec<SectorAllocation>,
    pub currency: String,
    pub quantity: Option<f64>,
    pub price: Option<f64>,
    /// 보유 통화 기준 평가액
    pub market_value: f64,
    pub fx_rate: f64,
    pub value_krw: f64,
    /// 조회 범위 전체 대비 비중(%)
    pub weight: f64,
    /// 주식 위험자산 내 비중(%) — equity 자산군만
    pub weight_in_equity: Option<f64>,
    /// 소속 종목의 목표 비중 (조회 범위 전체 대비 %)
    pub target_weight: Option<f64>,
    /// 소속 종목 합산 비중 − 종목 목표 비중 (%p)
    pub diff_pp: Option<f64>,
    pub exposures: Vec<String>,
    pub strategy_tags: Vec<String>,
    pub note: Option<String>,
    /// 매입단가 (보유 통화 기준)
    pub cost_basis: Option<f64>,
    /// 매입금액 (보유 통화 기준)
    pub purchase_amount: Option<f64>,
    /// 평가손익 (보유 통화 기준)
    pub unrealized_gain: Option<f64>,
    /// 평가손익 (원화 환산)
    pub unrealized_gain_krw: Option<f64>,
    /// 수익률 (%)
    pub return_rate: Option<f64>,
    pub updated_at: String,
}

/// 자산군별 현재 vs 목표
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct AssetClassView {
    pub code: String,
    pub name: String,
    pub current_value: f64,
    pub current_weight: f64,
    pub target_weight: f64,
    pub target_value: f64,
    /// 목표 금액 − 현재 금액 (양수면 부족)
    pub gap_value: f64,
    pub diff_pp: f64,
    pub tolerance_pp: f64,
    pub status: Status,
}

/// 시총·ETF 비교에서 같은 종목의 섹터 배정 전후 평가액
#[derive(Serialize, SimpleObject)]
pub struct HoldingBreakdown {
    pub full_value_krw: f64,
    pub allocated_value_krw: f64,
    /// 전체 보유액 중 이 섹터에 배정한 비율(%). 같은 상장 종목은 금액을 합산한 뒤 계산한다.
    pub allocation_pct: Option<f64>,
    /// 비교 대상 종목의 전체 보유액 합계 대비 배정 전 비중(%)
    pub full_weight: Option<f64>,
}

/// 계좌별 평가액을 합산한 뒤 섹터 기여 비율만큼 배정한 보유분
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct SectorPosition {
    pub stock_id: i64,
    pub value_krw: f64,
    /// 섹터 평가액 대비 보유 비중(%). 평가액이 없으면 null
    pub weight: Option<f64>,
    /// 이 섹터에 속한 종목의 전체 보유액 합계 대비 기여율 적용 전 비중(%)
    #[serde(skip)]
    pub full_weight: Option<f64>,
}

/// 섹터 상세에서 종목별 기여율을 적용하지 않았을 때의 평가액과 목표 대비 상태
#[derive(Debug, Clone, SimpleObject)]
pub struct SectorValuation {
    pub current_value: f64,
    pub weight_in_equity: f64,
    pub weight_in_total: f64,
    pub diff_pp: f64,
    pub status: Status,
}

/// 섹터별 현재 vs 목표 (위험자산 내부)
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct SectorView {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub current_value: f64,
    pub weight_in_equity: f64,
    pub weight_in_total: f64,
    /// 위험자산 내 목표(%)
    pub target_weight: f64,
    /// 조회 범위 전체 기준 목표(%) = 위험자산 목표 × 섹터 목표
    pub target_weight_in_total: f64,
    pub target_value: f64,
    pub gap_value: f64,
    pub diff_pp: f64,
    pub max_weight: Option<f64>,
    pub tolerance_pp: f64,
    pub status: Status,
    /// 이 섹터에서 현재 보유 중인 종목 이름
    pub holdings: Vec<String>,
    /// 섹터 배정액 내림차순, 미보유 관심종목 제외
    pub positions: Vec<SectorPosition>,
    /// 기여율을 적용하지 않은 상세 화면용 수치. 포트폴리오 합계와 경고에는 반영하지 않는다.
    #[serde(skip)]
    pub full_holdings: SectorValuation,
}

/// 섹터 그룹 합산 점검
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct SectorGroupView {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub sectors: Vec<String>,
    pub current_value: f64,
    pub weight_in_equity: f64,
    pub target_weight: Option<f64>,
    pub max_weight: Option<f64>,
    pub status: Status,
}

/// 계좌별 평가액
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct AccountView {
    #[serde(flatten)]
    #[graphql(flatten)]
    pub account: Account,
    pub holding_count: i64,
    pub value: f64,
    /// 조회 범위 전체 대비 비중(%)
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct OwnerView {
    pub owner: String,
    pub value: f64,
    pub weight: f64,
}

/// 보조 노출/전략 태그 집계. 같은 종목이 여러 태그에 중복 포함되므로 합계는 100%가 아니다.
/// holdings는 현재 보유 중인 종목명 목록이며, 여러 계좌에 나눠 보유한 종목도 한 번만 나온다.
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct TagView {
    pub tag: String,
    pub value: f64,
    pub weight: f64,
    pub holdings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct Alert {
    pub level: AlertLevel,
    pub scope: AlertScope,
    pub subject: String,
    pub message: String,
}

/// 종목별 합산 (여러 계좌에 나눠 보유한 같은 종목을 합친 값)
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct TopHolding {
    /// 종목 id (stocks.id)
    pub id: i64,
    /// 합산한 보유 행 id 전체 (평가액 내림차순)
    pub holding_ids: Vec<i64>,
    pub name: String,
    /// 가장 큰 비중을 가진 섹터 (기존 API 호환)
    pub sector: Option<String>,
    pub sector_allocations: Vec<SectorAllocation>,
    pub value_krw: f64,
    pub weight: f64,
}

/// 포트폴리오 현황 요약
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct Summary {
    pub settings: Settings,
    pub fx_rates: Vec<FxRate>,
    pub total_value: f64,
    pub equity_value: f64,
    /// 계좌별 보유 행 수
    pub holding_count: i64,
    /// 전체 관리·모니터링 종목 수 (보유 + 미보유)
    pub stock_count: i64,
    /// 미보유 모니터링 종목 수
    pub unheld_stock_count: i64,
    pub asset_classes: Vec<AssetClassView>,
    pub asset_class_target_sum: f64,
    pub sectors: Vec<SectorView>,
    pub sector_target_sum: f64,
    /// 종목별로 섹터에 배정되지 않은 비중에 해당하는 주식 위험자산 금액
    pub unclassified_equity_value: f64,
    /// 주식 평가액 중 내 섹터에 배정한 비율(%). 주식 평가액이 없으면 null
    pub sector_coverage: Option<f64>,
    /// 미분류 자산과 주식의 미배정 기여분을 합한 금액
    pub unclassified_value: f64,
    /// 자산군 또는 섹터 기여율을 추가로 지정할 수 있는 보유 종목 수
    pub unclassified_stock_count: i64,
    pub sector_groups: Vec<SectorGroupView>,
    pub owners: Vec<OwnerView>,
    /// 등록된 계좌 전체 (평가액 내림차순, 종목이 없는 계좌 포함)
    pub accounts: Vec<AccountView>,
    /// 계좌가 지정되지 않은 종목 금액
    pub unassigned_account_value: f64,
    pub exposures: Vec<TagView>,
    pub strategy_tags: Vec<TagView>,
    pub top_holdings: Vec<TopHolding>,
    pub alerts: Vec<Alert>,
}

pub(crate) fn value_krw(p: &Portfolio, h: &Holding) -> f64 {
    h.market_value * h.member_fx.or_else(|| p.fx(&h.currency)).unwrap_or(0.0)
}

pub(crate) fn holding_is_nonzero(h: &Holding) -> bool {
    h.market_value.abs() > EPS || h.quantity.is_some_and(|q| q.abs() > EPS)
}

fn totals(p: &Portfolio) -> (f64, f64) {
    let total: f64 = p.holdings.iter().map(|h| value_krw(p, h)).sum();
    let equity: f64 = p
        .holdings
        .iter()
        .filter(|h| p.stock(h.stock_id).is_some_and(|s| s.asset_class == EQUITY))
        .map(|h| value_krw(p, h))
        .sum();
    (total, equity)
}

/// 종목별 합산 정보 (stocks 전체 — 미보유 종목 포함)
struct StockAggregate<'a> {
    stock: &'a Stock,
    /// 보유 행 목록 (원화 평가액 내림차순)
    rows: Vec<(&'a Holding, f64)>,
    value: f64,
    held: bool,
}

fn stock_aggregates(p: &Portfolio) -> Vec<StockAggregate<'_>> {
    let mut by_stock: HashMap<i64, Vec<(&Holding, f64)>> = HashMap::new();
    for h in &p.holdings {
        by_stock.entry(h.stock_id).or_default().push((h, value_krw(p, h)));
    }
    for rows in by_stock.values_mut() {
        rows.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.id.cmp(&b.0.id)));
    }

    let mut out: Vec<StockAggregate<'_>> = p
        .stocks
        .iter()
        .map(|stock| {
            let rows = by_stock.remove(&stock.id).unwrap_or_default();
            let value: f64 = rows.iter().map(|(_, v)| *v).sum();
            let held = rows.iter().any(|(h, _)| holding_is_nonzero(h));
            StockAggregate { stock, rows, value, held }
        })
        .collect();
    out.sort_by(|a, b| {
        b.value
            .total_cmp(&a.value)
            .then_with(|| b.stock.target_weight.unwrap_or(-1.0).total_cmp(&a.stock.target_weight.unwrap_or(-1.0)))
            .then(a.stock.id.cmp(&b.stock.id))
    });
    out
}

/// 계좌 식별 정보와 개인 메모를 포함하지 않는 종목별 수량이다.
/// 일부 잔고에 수량이 없으면 합계는 null, 확인된 부분만 known_quantity로 반환한다.
#[derive(Serialize)]
pub struct Position<'a> {
    name: &'a str,
    symbol: Option<&'a str>,
    quantity: Option<f64>,
    quantity_complete: bool,
    known_quantity: Option<f64>,
    my_quantity: Option<f64>,
    my_quantity_complete: bool,
}

pub fn positions<'a>(p: &'a Portfolio, symbol: Option<&str>) -> Vec<Position<'a>> {
    stock_aggregates(p).into_iter()
        .filter(|a| a.held && symbol.is_none_or(|key| a.stock.symbol.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(key))))
        .map(|a| {
            let mut quantity = Some(0.0);
            let mut my_quantity = Some(0.0);
            let mut known_quantity = None;
            for (h, _) in a.rows.into_iter().filter(|(h, _)| holding_is_nonzero(h)) {
                if let Some(q) = h.quantity {
                    *known_quantity.get_or_insert(0.0) += q;
                }
                quantity = quantity.zip(h.quantity).map(|(sum, q)| sum + q);
                // 가족 조회에서 다른 구성원의 행은 모두 음수 ID다.
                if h.id > 0 {
                    my_quantity = my_quantity.zip(h.quantity).map(|(sum, q)| sum + q);
                }
            }
            Position {
                name: &a.stock.name,
                symbol: a.stock.symbol.as_deref(),
                quantity,
                quantity_complete: quantity.is_some(),
                known_quantity,
                my_quantity,
                my_quantity_complete: my_quantity.is_some(),
            }
        }).collect()
}

/// 종목 합산·비중 계산이 끝날 때까지 두 평가액 모두 반올림하지 않는다.
#[derive(Clone, Copy, Default)]
pub(crate) struct SectorAmounts {
    pub full: f64,
    pub allocated: f64,
}

impl SectorAmounts {
    pub fn add(&mut self, other: Self) {
        self.full += other.full;
        self.allocated += other.allocated;
    }

    pub fn allocated_weight_in(self, total: Self) -> Option<f64> {
        (total.allocated > 0.0).then(|| ratio(self.allocated, total.allocated))
    }

    pub fn full_weight_in(self, total: Self) -> Option<f64> {
        (total.full > 0.0).then(|| ratio(self.full, total.full))
    }

    pub fn breakdown(self, total: Self) -> HoldingBreakdown {
        HoldingBreakdown {
            full_value_krw: krw(self.full),
            allocated_value_krw: krw(self.allocated),
            allocation_pct: (self.full > 0.0).then(|| ratio(self.allocated, self.full)),
            full_weight: self.full_weight_in(total),
        }
    }
}

fn allocated_holdings(aggs: &[StockAggregate<'_>], sector_id: i64) -> (SectorAmounts, Vec<(i64, SectorAmounts)>) {
    let mut holdings: Vec<_> = aggs.iter()
        .filter(|a| a.held && a.stock.asset_class == EQUITY)
        .filter_map(|a| {
            let fraction = a.stock.sector_fraction(sector_id);
            (fraction > 0.0).then_some((a.stock.id, SectorAmounts {
                full: a.value,
                allocated: a.value * fraction,
            }))
        })
        .collect();
    holdings.sort_by(|a, b| b.1.allocated.total_cmp(&a.1.allocated).then(a.0.cmp(&b.0)));
    let mut total = SectorAmounts::default();
    for (_, amounts) in &holdings {
        total.add(*amounts);
    }
    (total, holdings)
}

fn sector_positions(aggs: &[StockAggregate<'_>], sector_id: i64) -> (SectorAmounts, Vec<SectorPosition>) {
    let (total, holdings) = allocated_holdings(aggs, sector_id);
    let positions = holdings.into_iter().map(|(stock_id, amounts)| SectorPosition {
        stock_id,
        value_krw: krw(amounts.allocated),
        weight: amounts.allocated_weight_in(total),
        full_weight: amounts.full_weight_in(total),
    }).collect();
    (total, positions)
}

pub(crate) fn sector_holdings(p: &Portfolio, sector_id: i64) -> (SectorAmounts, Vec<(i64, SectorAmounts)>) {
    allocated_holdings(&stock_aggregates(p), sector_id)
}

/// 모니터링·목표 종목 전체 (합산 평가액 내림차순, 미보유는 목표 비중 내림차순)
pub fn stock_views(p: &Portfolio) -> Vec<StockView> {
    let (total, equity) = totals(p);
    let aggs = stock_aggregates(p);
    aggs.into_iter()
        .map(|agg| {
            let s = agg.stock;
            let sector_allocations = model::named_sector_allocations(&s.sector_weights, &p.sectors);
            let raw_weight = ratio(agg.value, total);
            let target_value = s.target_weight.map(|t| krw(total * t / 100.0));
            let gap_value = target_value.map(|tv| krw(tv - agg.value));
            let diff_pp = s.target_weight.map(|t| pct(raw_weight - t));
            let mut accounts: Vec<String> = Vec::new();
            for (h, _) in &agg.rows {
                if let Some(acc) = h.account_id.and_then(|id| p.account(id)) {
                    let label = acc.label();
                    if !accounts.contains(&label) {
                        accounts.push(label);
                    }
                }
            }
            StockView {
                id: s.id,
                name: s.name.clone(),
                symbol: s.symbol.clone(),
                asset_class: s.asset_class.clone(),
                asset_class_name: p.asset_class(&s.asset_class).map(|a| a.name.clone()).unwrap_or_default(),
                sector: sector_allocations.first().map(|a| a.sector.clone()),
                sector_allocations,
                held: agg.held,
                holding_count: agg.rows.len() as i64,
                holding_ids: agg.rows.iter().map(|(h, _)| h.id).collect(),
                accounts,
                value_krw: krw(agg.value),
                weight: pct(raw_weight),
                weight_in_equity: (s.asset_class == EQUITY).then(|| pct(ratio(agg.value, equity))),
                target_weight: s.target_weight,
                target_value,
                gap_value,
                diff_pp,
                status: stock_status(&p.settings, raw_weight, agg.held, s.target_weight),
                exposures: s.exposures.clone(),
                strategy_tags: s.strategy_tags.clone(),
                note: s.note.clone(),
                updated_at: s.updated_at.clone(),
            }
        })
        .collect()
}

/// 종목 목록 필터 (모두 선택, 대소문자 무시)
#[derive(Debug, Default, serde::Deserialize)]
pub struct StockFilter {
    pub asset_class: Option<String>,
    pub sector: Option<String>,
    /// true = 보유 중만, false = 미보유 모니터링만
    pub held: Option<bool>,
    /// true = 목표 비중이 설정된 종목만, false = 목표 비중 없는 종목만
    pub has_target: Option<bool>,
    /// 종목명·티커·메모·태그 부분 일치
    pub query: Option<String>,
}

fn matches_sector(filter: &Option<String>, allocations: &[SectorAllocation]) -> bool {
    filter.as_deref().map(str::trim).filter(|s| !s.is_empty()).is_none_or(|name| {
        allocations.iter().any(|a| a.sector.eq_ignore_ascii_case(name))
    })
}

pub fn filter_stocks(views: Vec<StockView>, f: &StockFilter) -> Vec<StockView> {
    let matches = |field: &Option<String>, value: Option<&str>| match field.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(want) => value.is_some_and(|v| v.eq_ignore_ascii_case(want)),
        None => true,
    };
    let query = f.query.as_deref().map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
    views
        .into_iter()
        .filter(|s| matches(&f.asset_class, Some(&s.asset_class)))
        .filter(|s| matches_sector(&f.sector, &s.sector_allocations))
        .filter(|s| f.held.is_none_or(|want| s.held == want))
        .filter(|s| f.has_target.is_none_or(|want| s.target_weight.is_some() == want))
        .filter(|s| match &query {
            Some(q) => [Some(&s.name), s.symbol.as_ref(), s.note.as_ref()]
                .into_iter()
                .flatten()
                .chain(s.exposures.iter())
                .chain(s.strategy_tags.iter())
                .any(|t| t.to_lowercase().contains(q)),
            None => true,
        })
        .collect()
}

/// 평가액 내림차순으로 정렬된 보유 잔고 목록 (계좌별 한 행)
pub fn holding_views(p: &Portfolio) -> Vec<HoldingView> {
    let (total, equity) = totals(p);
    let mut stock_value_map: HashMap<i64, f64> = HashMap::new();
    for h in &p.holdings {
        *stock_value_map.entry(h.stock_id).or_default() += value_krw(p, h);
    }

    let mut views: Vec<HoldingView> = p
        .holdings
        .iter()
        .filter_map(|h| {
            let stock = p.stock(h.stock_id)?;
            let fx = h.member_fx.or_else(|| p.fx(&h.currency)).unwrap_or(0.0);
            let value = h.market_value * fx;
            let weight = ratio(value, total);
            let stock_weight = ratio(*stock_value_map.get(&stock.id).unwrap_or(&0.0), total);
            let account = h.account_id.and_then(|id| p.account(id));
            let sector_allocations = model::named_sector_allocations(&stock.sector_weights, &p.sectors);
            Some(HoldingView {
                id: h.id,
                stock_id: stock.id,
                name: stock.name.clone(),
                symbol: stock.symbol.clone(),
                owner: h.owner.clone(),
                account_id: h.account_id,
                account: account.map(Account::label),
                account_type: account.map(|a| a.account_type),
                asset_class: stock.asset_class.clone(),
                asset_class_name: p.asset_class(&stock.asset_class).map(|a| a.name.clone()).unwrap_or_default(),
                sector: sector_allocations.first().map(|a| a.sector.clone()),
                sector_allocations,
                currency: h.currency.clone(),
                quantity: h.quantity,
                price: h.price,
                market_value: h.market_value,
                fx_rate: fx,
                value_krw: krw(value),
                weight: pct(weight),
                weight_in_equity: (stock.asset_class == EQUITY).then(|| pct(ratio(value, equity))),
                target_weight: stock.target_weight,
                diff_pp: stock.target_weight.map(|t| pct(stock_weight - t)),
                exposures: stock.exposures.clone(),
                strategy_tags: stock.strategy_tags.clone(),
                note: stock.note.clone(),
                cost_basis: h.cost_basis,
                purchase_amount: h.purchase_amount,
                unrealized_gain: h.unrealized_gain,
                unrealized_gain_krw: h.unrealized_gain.map(|g| krw(g * fx)),
                return_rate: h.return_rate,
                updated_at: h.updated_at.clone(),
            })
        })
        .collect();
    views.sort_by(|a, b| b.value_krw.total_cmp(&a.value_krw).then(a.id.cmp(&b.id)));
    views
}

/// 보유 잔고 목록 필터 (모두 선택, 대소문자 무시)
#[derive(Debug, Default, serde::Deserialize)]
pub struct HoldingFilter {
    pub stock_id: Option<i64>,
    pub asset_class: Option<String>,
    pub sector: Option<String>,
    pub owner: Option<String>,
    pub account_id: Option<i64>,
    /// 계좌 종류 코드 또는 표시 이름 (isa, 연금저축 등)
    pub account_type: Option<String>,
    /// 종목명·티커·메모 부분 일치
    pub query: Option<String>,
}

pub fn filter_holdings(views: Vec<HoldingView>, f: &HoldingFilter) -> Vec<HoldingView> {
    let matches = |field: &Option<String>, value: Option<&str>| match field.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(want) => value.is_some_and(|v| v.eq_ignore_ascii_case(want)),
        None => true,
    };
    let query = f.query.as_deref().map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty());
    // 알 수 없는 계좌 종류는 아무 종목과도 맞지 않는다 (다른 필터와 같은 동작)
    let account_type = f.account_type.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(AccountType::parse);
    views
        .into_iter()
        .filter(|h| f.stock_id.is_none_or(|id| h.stock_id == id))
        .filter(|h| matches(&f.asset_class, Some(&h.asset_class)))
        .filter(|h| matches_sector(&f.sector, &h.sector_allocations))
        .filter(|h| matches(&f.owner, Some(&h.owner)))
        .filter(|h| f.account_id.is_none_or(|id| h.account_id == Some(id)))
        .filter(|h| account_type.is_none_or(|t| t.is_some() && h.account_type == t))
        .filter(|h| match &query {
            Some(q) => [Some(&h.name), h.symbol.as_ref(), h.note.as_ref()]
                .into_iter()
                .flatten()
                .any(|t| t.to_lowercase().contains(q)),
            None => true,
        })
        .collect()
}

fn tag_views(aggs: &[StockAggregate<'_>], total: f64, tags_of: impl Fn(&Stock) -> &Vec<String>) -> Vec<TagView> {
    let mut map: BTreeMap<String, (f64, Vec<String>)> = BTreeMap::new();
    for agg in aggs.iter().filter(|a| a.held) {
        for tag in tags_of(agg.stock) {
            let entry = map.entry(tag.clone()).or_default();
            entry.0 += agg.value;
            if !entry.1.contains(&agg.stock.name) {
                entry.1.push(agg.stock.name.clone());
            }
        }
    }
    let mut views: Vec<TagView> = map
        .into_iter()
        .map(|(tag, (value, holdings))| TagView {
            tag,
            value: krw(value),
            weight: pct(ratio(value, total)),
            holdings,
        })
        .collect();
    views.sort_by(|a, b| b.value.total_cmp(&a.value));
    views
}

/// 계좌별 평가액 (평가액 내림차순)과 계좌 미지정 금액
pub fn account_views(p: &Portfolio) -> (Vec<AccountView>, f64) {
    let (total, _) = totals(p);
    let mut views: Vec<AccountView> = p
        .accounts
        .iter()
        .map(|a| {
            let rows: Vec<&Holding> = p.holdings.iter().filter(|h| h.account_id == Some(a.id)).collect();
            let value: f64 = rows.iter().map(|h| value_krw(p, h)).sum();
            AccountView { account: a.clone(), holding_count: rows.len() as i64, value: krw(value), weight: pct(ratio(value, total)) }
        })
        .collect();
    views.sort_by(|a, b| b.value.total_cmp(&a.value).then(a.account.id.cmp(&b.account.id)));
    let unassigned: f64 = p.holdings.iter().filter(|h| h.account_id.is_none()).map(|h| value_krw(p, h)).sum();
    (views, krw(unassigned))
}

fn alert(level: AlertLevel, scope: AlertScope, subject: impl Into<String>, message: String) -> Alert {
    Alert { level, scope, subject: subject.into(), message }
}

pub fn compute(p: &Portfolio) -> Summary {
    let s = &p.settings;
    let (total, equity) = totals(p);
    let aggs = stock_aggregates(p);
    let mut alerts: Vec<Alert> = Vec::new();

    // Level 1: 자산군
    let asset_classes: Vec<AssetClassView> = p
        .asset_classes
        .iter()
        .map(|a| {
            let current: f64 = aggs
                .iter()
                .filter(|agg| agg.stock.asset_class == a.code)
                .map(|agg| agg.value)
                .sum();
            let weight = ratio(current, total);
            let target_value = total * a.target_weight / 100.0;
            let tolerance = a.tolerance_pp.unwrap_or(s.rebalance_band_pp);
            let st = status(weight, Some(a.target_weight), tolerance, None);
            if st != Status::Ok {
                alerts.push(alert(
                    AlertLevel::Warning,
                    AlertScope::AssetClass,
                    &a.name,
                    format!(
                        "{} 비중 {:.2}% — 목표 {:.2}% 대비 {:+.2}%p (허용 ±{}%p)",
                        a.name,
                        weight,
                        a.target_weight,
                        weight - a.target_weight,
                        tolerance
                    ),
                ));
            }
            AssetClassView {
                code: a.code.clone(),
                name: a.name.clone(),
                current_value: krw(current),
                current_weight: pct(weight),
                target_weight: a.target_weight,
                target_value: krw(target_value),
                gap_value: krw(target_value - current),
                diff_pp: pct(weight - a.target_weight),
                tolerance_pp: tolerance,
                status: st,
            }
        })
        .collect();
    let asset_class_target_sum = pct(p.asset_classes.iter().map(|a| a.target_weight).sum());
    if (asset_class_target_sum - 100.0).abs() > 0.01 {
        alerts.push(alert(
            AlertLevel::Warning,
            AlertScope::Config,
            "자산군 목표",
            format!("자산군 목표 비중 합계가 {asset_class_target_sum}%입니다 (100%여야 함)"),
        ));
    }

    // Level 2: 섹터 (종목의 기여 비중으로 평가액 배분)
    let equity_target = p.asset_class(EQUITY).map(|a| a.target_weight).unwrap_or(0.0);
    let mut sector_weights: BTreeMap<i64, (f64, f64)> = BTreeMap::new(); // id -> (value, weight_in_equity)
    let sectors: Vec<SectorView> = p
        .sectors
        .iter()
        .map(|sec| {
            let (amounts, positions) = sector_positions(&aggs, sec.id);
            let current = amounts.allocated;
            let w_eq = ratio(current, equity);
            sector_weights.insert(sec.id, (current, w_eq));
            let target_value = total * equity_target / 100.0 * sec.target_weight / 100.0;
            let tolerance = sec.tolerance_pp.unwrap_or(s.rebalance_band_pp);
            let valuation = |value| {
                let weight = ratio(value, equity);
                SectorValuation {
                    current_value: krw(value),
                    weight_in_equity: pct(weight),
                    weight_in_total: pct(ratio(value, total)),
                    diff_pp: pct(weight - sec.target_weight),
                    status: status(weight, Some(sec.target_weight), tolerance, sec.max_weight),
                }
            };
            let allocated = valuation(current);
            match allocated.status {
                Status::OverMax => alerts.push(alert(
                    AlertLevel::Critical,
                    AlertScope::Sector,
                    &sec.name,
                    format!(
                        "{} 위험자산 내 {:.2}% — 점검 상한 {}% 초과 (목표 {}%)",
                        sec.name,
                        w_eq,
                        sec.max_weight.unwrap_or_default(),
                        sec.target_weight
                    ),
                )),
                Status::Over => alerts.push(alert(
                    AlertLevel::Warning,
                    AlertScope::Sector,
                    &sec.name,
                    format!(
                        "{} 위험자산 내 {:.2}% — 목표 {}% 대비 {:+.2}%p 초과, 신규 매수 제한 검토",
                        sec.name,
                        w_eq,
                        sec.target_weight,
                        w_eq - sec.target_weight
                    ),
                )),
                Status::Under => alerts.push(alert(
                    AlertLevel::Info,
                    AlertScope::Sector,
                    &sec.name,
                    format!(
                        "{} 위험자산 내 {:.2}% — 목표 {}% 대비 {:.2}%p 부족 (부족액 {}원)",
                        sec.name,
                        w_eq,
                        sec.target_weight,
                        sec.target_weight - w_eq,
                        won(target_value - current)
                    ),
                )),
                Status::Ok => {}
            }
            SectorView {
                id: sec.id,
                name: sec.name.clone(),
                description: sec.description.clone(),
                current_value: allocated.current_value,
                weight_in_equity: allocated.weight_in_equity,
                weight_in_total: allocated.weight_in_total,
                target_weight: sec.target_weight,
                target_weight_in_total: pct(equity_target * sec.target_weight / 100.0),
                target_value: krw(target_value),
                gap_value: krw(target_value - current),
                diff_pp: allocated.diff_pp,
                max_weight: sec.max_weight,
                tolerance_pp: tolerance,
                status: allocated.status,
                holdings: positions.iter().filter_map(|pos| p.stock(pos.stock_id)).map(|s| s.name.clone()).collect(),
                positions,
                full_holdings: valuation(amounts.full),
            }
        })
        .collect();
    let sector_target_sum = pct(p.sectors.iter().map(|x| x.target_weight).sum());
    if !p.sectors.is_empty() && (sector_target_sum - 100.0).abs() > 0.01 {
        alerts.push(alert(
            AlertLevel::Warning,
            AlertScope::Config,
            "섹터 목표",
            format!("섹터 목표 비중 합계가 {sector_target_sum}%입니다 (100%여야 함)"),
        ));
    }

    let unassigned: Vec<_> = aggs.iter()
        .filter(|agg| agg.held && agg.stock.asset_class == crate::family::UNASSIGNED)
        .collect();
    let unclassified: Vec<_> = aggs
        .iter()
        .filter(|agg| agg.held && agg.stock.asset_class == EQUITY)
        .filter_map(|agg| {
            let weight = model::unclassified_sector_weight(&agg.stock.sector_weights);
            (weight > 0.0).then_some((agg, agg.value * (weight / 100.0)))
        })
        .collect();
    let unclassified_equity_value: f64 = unclassified.iter().map(|(_, value)| value).sum();
    if !unclassified.is_empty() {
        let names: Vec<_> = unclassified.iter().map(|(agg, _)| agg.stock.name.as_str()).collect();
        alerts.push(alert(
            AlertLevel::Warning,
            AlertScope::Holding,
            "미분류",
            format!("미분류 섹터 비중이 있는 주식 위험자산 {}개: {}", names.len(), names.join(", ")),
        ));
    }

    // 섹터 그룹 합산 점검
    let sector_groups: Vec<SectorGroupView> = p
        .sector_groups
        .iter()
        .map(|g| {
            let (value, weight) = p
                .sectors
                .iter()
                .filter(|sec| g.sectors.iter().any(|n| n.eq_ignore_ascii_case(&sec.name)))
                .filter_map(|sec| sector_weights.get(&sec.id))
                .fold((0.0, 0.0), |acc, (v, w)| (acc.0 + v, acc.1 + w));
            let st = status(weight, g.target_weight, s.rebalance_band_pp, g.max_weight);
            if st == Status::OverMax {
                alerts.push(alert(
                    AlertLevel::Critical,
                    AlertScope::SectorGroup,
                    &g.name,
                    format!(
                        "{} 위험자산 내 합산 {:.2}% — 점검 상한 {}% 초과, 집중위험 재검토",
                        g.name,
                        weight,
                        g.max_weight.unwrap_or_default()
                    ),
                ));
            }
            SectorGroupView {
                id: g.id,
                name: g.name.clone(),
                description: g.description.clone(),
                sectors: g.sectors.clone(),
                current_value: krw(value),
                weight_in_equity: pct(weight),
                target_weight: g.target_weight,
                max_weight: g.max_weight,
                status: st,
            }
        })
        .collect();

    // Level 3: 개별 종목 한도 및 목표 점검 (계좌별 보유분 합산 + 미보유 목표 종목 포함)
    for agg in &aggs {
        let name = &agg.stock.name;
        let raw_weight = ratio(agg.value, total);
        let weight = pct(raw_weight);
        let merged = if agg.rows.len() > 1 { format!(" (보유 {}건 합산)", agg.rows.len()) } else { String::new() };
        if weight > s.single_holding_max_weight + EPS {
            alerts.push(alert(
                AlertLevel::Critical,
                AlertScope::Holding,
                name,
                format!(
                    "{name} 포트폴리오 전체 비중 {weight:.2}%{merged} — 단일 종목 한도 {}% 초과, 신규 매수 제한 검토",
                    s.single_holding_max_weight
                ),
            ));
        }
        if let Some(target) = agg.stock.target_weight {
            let target = pct(target);
            let diff = pct(raw_weight - target);
            let target_value = total * target / 100.0;
            if diff >= s.holding_rebalance_pp {
                alerts.push(alert(
                    AlertLevel::Critical,
                    AlertScope::Holding,
                    name,
                    format!("{name} {weight:.2}%{merged} — 종목 목표 {target}% 대비 {diff:+.2}%p, 리밸런싱 검토"),
                ));
            } else if diff >= s.holding_buy_stop_pp {
                alerts.push(alert(
                    AlertLevel::Warning,
                    AlertScope::Holding,
                    name,
                    format!("{name} {weight:.2}%{merged} — 종목 목표 {target}% 대비 {diff:+.2}%p, 신규 매수 중단 검토"),
                ));
            } else if target > EPS && !agg.held {
                alerts.push(alert(
                    AlertLevel::Info,
                    AlertScope::Holding,
                    name,
                    format!("{name} 미보유 — 종목 목표 {target}% (목표 금액 {}원)", won(target_value)),
                ));
            } else if target > EPS && pct(target - raw_weight) >= s.holding_buy_stop_pp {
                alerts.push(alert(
                    AlertLevel::Info,
                    AlertScope::Holding,
                    name,
                    format!(
                        "{name} {weight:.2}%{merged} — 종목 목표 {target}% 대비 {:.2}%p 부족 (부족액 {}원)",
                        pct(target - raw_weight),
                        won(target_value - agg.value)
                    ),
                ));
            }
        }
    }

    // 소유자별
    let mut owner_map: BTreeMap<String, f64> = BTreeMap::new();
    for h in &p.holdings {
        *owner_map.entry(h.owner.clone()).or_default() += value_krw(p, h);
    }
    let mut owners: Vec<OwnerView> = owner_map
        .into_iter()
        .map(|(owner, value)| OwnerView { owner, value: krw(value), weight: pct(ratio(value, total)) })
        .collect();
    owners.sort_by(|a, b| b.value.total_cmp(&a.value));

    let (accounts, unassigned_account_value) = account_views(p);

    alerts.sort_by_key(|a| a.level); // Critical → Warning → Info (안정 정렬)

    let unheld_stock_count = aggs.iter().filter(|a| !a.held).count() as i64;

    Summary {
        settings: s.clone(),
        fx_rates: p.fx_rates.clone(),
        total_value: krw(total),
        equity_value: krw(equity),
        holding_count: p.holdings.len() as i64,
        stock_count: p.stocks.len() as i64,
        unheld_stock_count,
        asset_classes,
        asset_class_target_sum,
        sectors,
        sector_target_sum,
        unclassified_equity_value: krw(unclassified_equity_value),
        sector_coverage: (equity > EPS).then(|| pct(ratio(equity - unclassified_equity_value, equity))),
        unclassified_value: krw(unclassified_equity_value + unassigned.iter().map(|a| a.value).sum::<f64>()),
        unclassified_stock_count: (unclassified.len() + unassigned.len()) as i64,
        sector_groups,
        owners,
        accounts,
        unassigned_account_value,
        exposures: tag_views(&aggs, total, |st| &st.exposures),
        strategy_tags: tag_views(&aggs, total, |st| &st.strategy_tags),
        top_holdings: aggs
            .iter()
            .filter(|agg| agg.held)
            .take(10)
            .map(|agg| {
                let sector_allocations = model::named_sector_allocations(&agg.stock.sector_weights, &p.sectors);
                TopHolding {
                    id: agg.stock.id,
                    holding_ids: agg.rows.iter().map(|(h, _)| h.id).collect(),
                    name: agg.stock.name.clone(),
                    sector: sector_allocations.first().map(|a| a.sector.clone()),
                    sector_allocations,
                    value_krw: krw(agg.value),
                    weight: pct(ratio(agg.value, total)),
                }
            })
            .collect(),
        alerts,
    }
}
