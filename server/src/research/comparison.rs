//! 웹과 MCP에서 같은 종목 식별 규칙과 섹터 비중을 사용한다.
use super::{Basket, canonical_symbol, funds, local_symbol, sector_budget};
use crate::{
    model::{Portfolio, Sector},
    summary::{self, HoldingBreakdown, SectorAmounts},
};
use anyhow::{Context, Result, ensure};
use async_graphql::SimpleObject;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(SimpleObject)]
pub struct SectorEtf {
    pub symbol: String,
    pub name: String,
    pub source: String,
    pub source_url: String,
    pub as_of: Option<String>,
    pub rows: Vec<EtfRow>,
}

#[derive(Default, Serialize, SimpleObject)]
pub struct EtfRow {
    pub name: String,
    /// ETF가 제공한 원문. 원장의 한글 표시명과 별도로 보존한다.
    pub provider_name: Option<String>,
    /// 신규 추가 전에 검토할 내 원장의 무티커 보유 종목 ID. 이름만으로 비중을 합산하지 않는다.
    pub unresolved_ids: Vec<i64>,
    pub symbol: Option<String>,
    pub exchange: Option<String>,
    pub etf_weight: Option<f64>,
    /// 식별할 수 없는 ETF 구성종목은 null
    pub holding: Option<HoldingBreakdown>,
    /// 이 섹터의 전체 배정액 대비 배정 후 비중(%)
    pub current_sector_weight: Option<f64>,
    /// 현재 섹터 내 보유 비중 − ETF 비중(%p)
    pub current_diff_pp: Option<f64>,
    /// 기여율 적용 전 비중 − ETF 비중(%p)
    pub full_diff_pp: Option<f64>,
    pub target_sector_weight: Option<f64>,
    /// 섹터 내 목표 비중 − ETF 비중(%p)
    pub diff_pp: Option<f64>,
    pub match_status: String,
    pub id: Option<i64>,
    pub held: Option<bool>,
    /// 섹터 밖에서 이미 관리 중인 종목
    pub tracked_stock_id: Option<i64>,
}

pub(super) fn rows(p: &Portfolio, sector: &Sector, basket: &Basket) -> Result<Vec<EtfRow>> {
    let budget = sector_budget(p, sector)?;
    let (total, holdings) = summary::sector_holdings(p, sector.id);
    let holdings: BTreeMap<_, _> = holdings.into_iter().collect();
    let mut rows = Vec::new();
    let mut members = BTreeMap::<String, (EtfRow, SectorAmounts)>::new();
    for h in &basket.stocks {
        if let Some(symbol) = local_symbol(h) {
            let (row, _) = members.entry(canonical_symbol(&symbol)).or_insert_with(|| {
                (
                    EtfRow {
                        name: h.name.clone(),
                        provider_name: Some(h.name.clone()),
                        symbol: Some(symbol),
                        etf_weight: Some(0.0),
                        target_sector_weight: (budget > 0.0).then_some(0.0),
                        match_status: "etf_only".into(),
                        ..Default::default()
                    },
                    SectorAmounts::default(),
                )
            });
            row.etf_weight = row.etf_weight.zip(h.weight).map(|(sum, w)| sum + w);
        } else {
            rows.push(EtfRow {
                name: h.name.clone(),
                provider_name: Some(h.name.clone()),
                symbol: (!h.symbol.is_empty()).then(|| h.symbol.clone()),
                exchange: Some(h.exchange.clone()),
                etf_weight: h.weight,
                match_status: "unresolved".into(),
                ..Default::default()
            });
        }
    }

    let mut names_without_ticker = BTreeSet::new();
    for stock in &p.stocks {
        if stock.symbol.is_none() && stock.asset_class == crate::model::EQUITY
            && p.holdings.iter().any(|h| h.stock_id == stock.id && crate::model::has_balance(h.quantity,h.market_value)) {
            names_without_ticker.insert(stock.name.trim().to_ascii_uppercase());
        }
        let member = stock
            .symbol
            .as_deref()
            .and_then(|s| members.get_mut(&canonical_symbol(s)));
        let fraction = stock.sector_fraction(sector.id);
        if fraction == 0.0 {
            if let Some((row, _)) = member
                && row.id.is_none()
            {
                row.tracked_stock_id = Some(stock.id);
                row.name.clone_from(&stock.name);
            }
            continue;
        }
        let amounts = holdings.get(&stock.id).copied().unwrap_or_default();
        let target = stock
            .target_weight
            .filter(|_| budget > 0.0)
            .map(|w| 100.0 * w * fraction / budget);
        let held = holdings.contains_key(&stock.id);
        if let Some((row, combined)) = member {
            // '005930'과 '005930.KS'처럼 한 티커가 두 형태로 저장된 경우 배정 전후 금액을 각각 더한다.
            if row.id.is_none() {
                row.name.clone_from(&stock.name);
                row.symbol.clone_from(&stock.symbol);
                row.id = Some(stock.id);
                row.tracked_stock_id = None;
                row.match_status = "matched".into();
            }
            row.held = Some(row.held.unwrap_or(false) || held);
            combined.add(amounts);
            row.target_sector_weight = row.target_sector_weight.zip(target).map(|(a, b)| a + b);
        } else {
            let status = if stock.symbol.is_none() {
                "unresolved"
            } else if basket.other_weight.is_none() {
                "outside_top_10"
            } else {
                "portfolio_only"
            };
            rows.push(EtfRow {
                name: stock.name.clone(),
                symbol: stock.symbol.clone(),
                id: Some(stock.id),
                held: Some(held),
                holding: Some(amounts.breakdown(total)),
                current_sector_weight: amounts.allocated_weight_in(total),
                target_sector_weight: target,
                match_status: status.into(),
                ..Default::default()
            });
        }
    }
    rows.extend(members.into_values().map(|(mut row, amounts)| {
        // ETF 티커로 관심종목을 추가할 수 있어도 이름만 같은 원장 종목의 보유 비중은 확정할 수 없다.
        let provided = row.provider_name.as_deref().unwrap_or(&row.name);
        row.unresolved_ids = crate::stock_review::unresolved(p,provided);
        if row.held != Some(true)
            && (!row.unresolved_ids.is_empty() || names_without_ticker.contains(&provided.trim().to_ascii_uppercase()))
        {
            if row.id.is_none() && row.tracked_stock_id.is_none() {
                row.target_sector_weight = None;
            }
        } else {
            row.holding = Some(amounts.breakdown(total));
            row.current_sector_weight = amounts.allocated_weight_in(total);
        }
        let diff = |weight: Option<f64>| weight.zip(row.etf_weight).map(|(v, w)| v - w);
        row.current_diff_pp = diff(row.current_sector_weight);
        row.full_diff_pp = diff(row.holding.as_ref().and_then(|holding| holding.full_weight));
        row.diff_pp = diff(row.target_sector_weight);
        row
    }));
    rows.sort_by(|a, b| {
        b.etf_weight
            .partial_cmp(&a.etf_weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(rows)
}

pub async fn top_holdings(p: &Portfolio, sector_id: i64, symbol: &str) -> Result<SectorEtf> {
    let symbol = symbol.trim().to_ascii_uppercase();
    let sector = p.sector(sector_id).context("등록된 섹터를 지정하세요")?;
    ensure!(
        sector.benchmark_etfs.contains(&symbol),
        "이 섹터에 등록한 ETF를 지정하세요"
    );
    let snapshot = funds::cached(&symbol).await?;
    let (basket, fund) = snapshot.as_ref();
    let rows: Vec<_> = rows(p, sector, basket)?
        .into_iter()
        .filter(|row| row.etf_weight.is_some())
        .take(10)
        .collect();
    ensure!(!rows.is_empty(), "편입 비중이 공개된 종목이 없습니다");
    Ok(SectorEtf {
        symbol,
        name: fund["name"].as_str().context("ETF 상품명 누락")?.into(),
        source: basket.source.into(),
        source_url: fund["product_url"]
            .as_str()
            .or_else(|| fund["holdings_url"].as_str())
            .context("ETF 자료 출처 누락")?
            .into(),
        as_of: basket.date.clone(),
        rows,
    })
}
