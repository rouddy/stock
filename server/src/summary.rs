//! 현재 비중·목표 대비 차이·경고 계산.
//!
//! 모든 금액은 KRW(원 단위 반올림), 비중은 %(소수 둘째 자리 반올림)로 내보낸다.
//! 섹터 목표 금액은 문서의 공식을 따른다:
//!   가족 전체 평가액 × 위험자산 목표 비중 × 해당 섹터 목표 비중

use std::collections::{BTreeMap, HashMap};

use async_graphql::{Enum, SimpleObject};
use serde::Serialize;

use crate::model::{Account, AccountType, EQUITY, FxRate, Holding, Portfolio, Settings};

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

/// 보유 종목(계좌별 한 행) + 환산 금액·비중
#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct HoldingView {
    pub id: i64,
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
    pub sector: Option<String>,
    pub currency: String,
    pub quantity: Option<f64>,
    pub price: Option<f64>,
    /// 보유 통화 기준 평가액
    pub market_value: f64,
    pub fx_rate: f64,
    pub value_krw: f64,
    /// 가족 전체 대비 비중(%)
    pub weight: f64,
    /// 주식 위험자산 내 비중(%) — equity 자산군만
    pub weight_in_equity: Option<f64>,
    pub target_weight: Option<f64>,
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

/// 주 섹터별 현재 vs 목표 (위험자산 내부)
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
    /// 가족 전체 기준 목표(%) = 위험자산 목표 × 섹터 목표
    pub target_weight_in_total: f64,
    pub target_value: f64,
    pub gap_value: f64,
    pub diff_pp: f64,
    pub max_weight: Option<f64>,
    pub tolerance_pp: f64,
    pub status: Status,
    pub holdings: Vec<String>,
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
    /// 가족 전체 대비 비중(%)
    pub weight: f64,
}

#[derive(Debug, Clone, Serialize, SimpleObject)]
pub struct OwnerView {
    pub owner: String,
    pub value: f64,
    pub weight: f64,
}

/// 보조 노출/전략 태그 집계. 같은 종목이 여러 태그에 중복 포함되므로 합계는 100%가 아니다.
/// holdings는 종목명 목록이며, 여러 계좌에 나눠 보유한 종목도 한 번만 나온다.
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
    /// 평가액이 가장 큰 행의 id
    pub id: i64,
    /// 합산한 행 id 전체 (평가액 내림차순)
    pub holding_ids: Vec<i64>,
    pub name: String,
    pub sector: Option<String>,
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
    pub holding_count: i64,
    pub asset_classes: Vec<AssetClassView>,
    pub asset_class_target_sum: f64,
    pub sectors: Vec<SectorView>,
    pub sector_target_sum: f64,
    /// 주 섹터가 지정되지 않은 주식 위험자산 금액
    pub unclassified_equity_value: f64,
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

fn value_krw(p: &Portfolio, h: &Holding) -> f64 {
    h.market_value * p.fx(&h.currency).unwrap_or(0.0)
}

fn totals(p: &Portfolio) -> (f64, f64) {
    let total: f64 = p.holdings.iter().map(|h| value_krw(p, h)).sum();
    let equity: f64 = p.holdings.iter().filter(|h| h.asset_class == EQUITY).map(|h| value_krw(p, h)).sum();
    (total, equity)
}

/// 평가액 내림차순으로 정렬된 종목 목록
pub fn holding_views(p: &Portfolio) -> Vec<HoldingView> {
    let (total, equity) = totals(p);
    let mut views: Vec<HoldingView> = p
        .holdings
        .iter()
        .map(|h| {
            let fx = p.fx(&h.currency).unwrap_or(0.0);
            let value = h.market_value * fx;
            let weight = ratio(value, total);
            let account = h.account_id.and_then(|id| p.account(id));
            HoldingView {
                id: h.id,
                name: h.name.clone(),
                symbol: h.symbol.clone(),
                owner: h.owner.clone(),
                account_id: h.account_id,
                account: account.map(Account::label),
                account_type: account.map(|a| a.account_type),
                asset_class: h.asset_class.clone(),
                asset_class_name: p.asset_class(&h.asset_class).map(|a| a.name.clone()).unwrap_or_default(),
                sector: h.sector_id.and_then(|id| p.sector(id)).map(|s| s.name.clone()),
                currency: h.currency.clone(),
                quantity: h.quantity,
                price: h.price,
                market_value: h.market_value,
                fx_rate: fx,
                value_krw: krw(value),
                weight: pct(weight),
                weight_in_equity: (h.asset_class == EQUITY).then(|| pct(ratio(value, equity))),
                target_weight: h.target_weight,
                diff_pp: h.target_weight.map(|t| pct(weight - t)),
                exposures: h.exposures.clone(),
                strategy_tags: h.strategy_tags.clone(),
                note: h.note.clone(),
                cost_basis: h.cost_basis,
                purchase_amount: h.purchase_amount,
                unrealized_gain: h.unrealized_gain,
                unrealized_gain_krw: h.unrealized_gain.map(|g| krw(g * fx)),
                return_rate: h.return_rate,
                updated_at: h.updated_at.clone(),
            }
        })
        .collect();
    views.sort_by(|a, b| b.value_krw.total_cmp(&a.value_krw).then(a.id.cmp(&b.id)));
    views
}

/// 종목 목록 필터 (모두 선택, 대소문자 무시)
#[derive(Debug, Default, serde::Deserialize)]
pub struct HoldingFilter {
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
        .filter(|h| matches(&f.asset_class, Some(&h.asset_class)))
        .filter(|h| matches(&f.sector, h.sector.as_deref()))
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

/// 종목명 목록 (같은 종목을 여러 계좌에 보유해도 한 번만)
fn unique_names<'a>(holdings: impl IntoIterator<Item = &'a Holding>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for h in holdings {
        if !names.contains(&h.name) {
            names.push(h.name.clone());
        }
    }
    names
}

fn tag_views(p: &Portfolio, total: f64, tags_of: impl Fn(&Holding) -> &Vec<String>) -> Vec<TagView> {
    let mut map: BTreeMap<String, (f64, Vec<&Holding>)> = BTreeMap::new();
    for h in &p.holdings {
        for tag in tags_of(h) {
            let entry = map.entry(tag.clone()).or_default();
            entry.0 += value_krw(p, h);
            entry.1.push(h);
        }
    }
    let mut views: Vec<TagView> = map
        .into_iter()
        .map(|(tag, (value, holdings))| TagView {
            tag,
            value: krw(value),
            weight: pct(ratio(value, total)),
            holdings: unique_names(holdings),
        })
        .collect();
    views.sort_by(|a, b| b.value.total_cmp(&a.value));
    views
}

/// 같은 종목(Holding::stock_key)의 계좌별 행을 합친 값
struct StockTotal<'a> {
    /// 평가액 내림차순. 첫 행이 대표(이름·섹터 표시용)
    rows: Vec<&'a Holding>,
    value: f64,
    /// 행별 종목 목표의 합. 목표가 있는 행이 하나도 없으면 None
    target_weight: Option<f64>,
}

/// 종목별 합산 (평가액 내림차순)
fn stock_totals(p: &Portfolio) -> Vec<StockTotal<'_>> {
    let mut rows: Vec<(&Holding, f64)> = p.holdings.iter().map(|h| (h, value_krw(p, h))).collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.id.cmp(&b.0.id)));
    let mut stocks: Vec<StockTotal> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for (h, value) in rows {
        let i = *index.entry(h.stock_key()).or_insert_with(|| {
            stocks.push(StockTotal { rows: Vec::new(), value: 0.0, target_weight: None });
            stocks.len() - 1
        });
        let st = &mut stocks[i];
        st.rows.push(h);
        st.value += value;
        if let Some(t) = h.target_weight {
            st.target_weight = Some(st.target_weight.unwrap_or(0.0) + t);
        }
    }
    stocks.sort_by(|a, b| b.value.total_cmp(&a.value)); // 안정 정렬: 같은 금액이면 대표 행 순서 유지
    stocks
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
    let mut alerts: Vec<Alert> = Vec::new();

    // Level 1: 자산군
    let asset_classes: Vec<AssetClassView> = p
        .asset_classes
        .iter()
        .map(|a| {
            let current: f64 =
                p.holdings.iter().filter(|h| h.asset_class == a.code).map(|h| value_krw(p, h)).sum();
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

    // Level 2: 주 섹터 (위험자산 내부)
    let equity_target = p.asset_class(EQUITY).map(|a| a.target_weight).unwrap_or(0.0);
    let mut sector_weights: BTreeMap<i64, (f64, f64)> = BTreeMap::new(); // id -> (value, weight_in_equity)
    let sectors: Vec<SectorView> = p
        .sectors
        .iter()
        .map(|sec| {
            let members: Vec<&Holding> = p
                .holdings
                .iter()
                .filter(|h| h.asset_class == EQUITY && h.sector_id == Some(sec.id))
                .collect();
            let current: f64 = members.iter().map(|h| value_krw(p, h)).sum();
            let w_eq = ratio(current, equity);
            sector_weights.insert(sec.id, (current, w_eq));
            let target_value = total * equity_target / 100.0 * sec.target_weight / 100.0;
            let tolerance = sec.tolerance_pp.unwrap_or(s.rebalance_band_pp);
            let st = status(w_eq, Some(sec.target_weight), tolerance, sec.max_weight);
            match st {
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
                current_value: krw(current),
                weight_in_equity: pct(w_eq),
                weight_in_total: pct(ratio(current, total)),
                target_weight: sec.target_weight,
                target_weight_in_total: pct(equity_target * sec.target_weight / 100.0),
                target_value: krw(target_value),
                gap_value: krw(target_value - current),
                diff_pp: pct(w_eq - sec.target_weight),
                max_weight: sec.max_weight,
                tolerance_pp: tolerance,
                status: st,
                holdings: unique_names(members.iter().copied()),
            }
        })
        .collect();
    let sector_target_sum = pct(p.sectors.iter().map(|x| x.target_weight).sum());
    if !p.sectors.is_empty() && (sector_target_sum - 100.0).abs() > 0.01 {
        alerts.push(alert(
            AlertLevel::Warning,
            AlertScope::Config,
            "섹터 목표",
            format!("주 섹터 목표 비중 합계가 {sector_target_sum}%입니다 (100%여야 함)"),
        ));
    }

    let unclassified: Vec<&Holding> =
        p.holdings.iter().filter(|h| h.asset_class == EQUITY && h.sector_id.is_none()).collect();
    let unclassified_equity_value: f64 = unclassified.iter().map(|h| value_krw(p, h)).sum();
    if !unclassified.is_empty() {
        let names = unique_names(unclassified.iter().copied());
        alerts.push(alert(
            AlertLevel::Warning,
            AlertScope::Holding,
            "미분류",
            format!("주 섹터가 없는 주식 위험자산 {}개: {}", names.len(), names.join(", ")),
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

    // Level 3: 개별 종목 한도 — 같은 종목은 모든 계좌 보유분을 합산해 점검한다
    let stocks = stock_totals(p);
    for st in &stocks {
        let name = &st.rows[0].name;
        let raw_weight = ratio(st.value, total);
        let weight = pct(raw_weight);
        let merged = if st.rows.len() > 1 { format!(" (보유 {}건 합산)", st.rows.len()) } else { String::new() };
        if weight > s.single_holding_max_weight + EPS {
            alerts.push(alert(
                AlertLevel::Critical,
                AlertScope::Holding,
                name,
                format!(
                    "{name} 가족 전체 비중 {weight:.2}%{merged} — 단일 종목 한도 {}% 초과, 신규 매수 제한 검토",
                    s.single_holding_max_weight
                ),
            ));
        }
        if let Some(target) = st.target_weight {
            let target = pct(target);
            let diff = pct(raw_weight - target);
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

    Summary {
        settings: s.clone(),
        fx_rates: p.fx_rates.clone(),
        total_value: krw(total),
        equity_value: krw(equity),
        holding_count: p.holdings.len() as i64,
        asset_classes,
        asset_class_target_sum,
        sectors,
        sector_target_sum,
        unclassified_equity_value: krw(unclassified_equity_value),
        sector_groups,
        owners,
        accounts,
        unassigned_account_value,
        exposures: tag_views(p, total, |h| &h.exposures),
        strategy_tags: tag_views(p, total, |h| &h.strategy_tags),
        top_holdings: stocks
            .iter()
            .take(10)
            .map(|st| {
                let first = st.rows[0];
                TopHolding {
                    id: first.id,
                    holding_ids: st.rows.iter().map(|h| h.id).collect(),
                    name: first.name.clone(),
                    sector: first.sector_id.and_then(|id| p.sector(id)).map(|s| s.name.clone()),
                    value_krw: krw(st.value),
                    weight: pct(ratio(st.value, total)),
                }
            })
            .collect(),
        alerts,
    }
}
