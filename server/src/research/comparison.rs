//! 웹과 MCP에서 같은 종목 식별 규칙과 섹터 비중을 사용한다.
use super::{Basket, canonical_symbol, funds, local_symbol, sector_budget};
use crate::{
    model::{Portfolio, Sector},
    summary,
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
    pub symbol: Option<String>,
    pub exchange: Option<String>,
    pub etf_weight: Option<f64>,
    pub current_sector_weight: Option<f64>,
    /// 현재 섹터 내 보유 비중 − ETF 비중(%p)
    pub current_diff_pp: Option<f64>,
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
    let weights: BTreeMap<_, _> = summary::sector_positions(p, sector.id)
        .into_iter()
        .map(|pos| (pos.stock_id, pos.weight))
        .collect();
    let zero = weights.values().any(Option::is_some).then_some(0.0);
    let mut rows = Vec::new();
    let mut members = BTreeMap::<String, EtfRow>::new();
    for h in &basket.stocks {
        if let Some(symbol) = local_symbol(h) {
            let row = members
                .entry(canonical_symbol(&symbol))
                .or_insert_with(|| EtfRow {
                    name: h.name.clone(),
                    symbol: Some(symbol),
                    etf_weight: Some(0.0),
                    current_sector_weight: zero,
                    target_sector_weight: (budget > 0.0).then_some(0.0),
                    match_status: "etf_only".into(),
                    ..Default::default()
                });
            row.etf_weight = row.etf_weight.zip(h.weight).map(|(sum, w)| sum + w);
        } else {
            rows.push(EtfRow {
                name: h.name.clone(),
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
        if stock.symbol.is_none() {
            names_without_ticker.insert(stock.name.to_ascii_uppercase());
        }
        let member = stock
            .symbol
            .as_deref()
            .and_then(|s| members.get_mut(&canonical_symbol(s)));
        let fraction = stock.sector_fraction(sector.id);
        if fraction == 0.0 {
            if let Some(row) = member
                && row.id.is_none()
            {
                row.tracked_stock_id = Some(stock.id);
            }
            continue;
        }
        let current = weights.get(&stock.id).copied().unwrap_or(zero);
        let target = stock
            .target_weight
            .filter(|_| budget > 0.0)
            .map(|w| 100.0 * w * fraction / budget);
        let held = weights.contains_key(&stock.id);
        if let Some(row) = member {
            // '005930'과 '005930.KS'처럼 한 티커가 두 형태로 저장된 경우 배정액을 더한다.
            if row.id.is_none() {
                row.name.clone_from(&stock.name);
                row.symbol.clone_from(&stock.symbol);
                row.id = Some(stock.id);
                row.tracked_stock_id = None;
                row.match_status = "matched".into();
            }
            row.held = Some(row.held.unwrap_or(false) || held);
            row.current_sector_weight = row.current_sector_weight.zip(current).map(|(a, b)| a + b);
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
                current_sector_weight: current,
                target_sector_weight: target,
                match_status: status.into(),
                ..Default::default()
            });
        }
    }
    rows.extend(members.into_values().map(|mut row| {
        // 이름만 같은 종목을 보유 비중 0%로 단정하거나 새 관심종목으로 중복 등록하지 않는다.
        if row.id.is_none()
            && row.tracked_stock_id.is_none()
            && names_without_ticker.contains(&row.name.trim().to_ascii_uppercase())
        {
            row.match_status = "unresolved".into();
            row.current_sector_weight = None;
            row.target_sector_weight = None;
        }
        row.current_diff_pp = row
            .current_sector_weight
            .zip(row.etf_weight)
            .map(|(v, w)| v - w);
        row.diff_pp = row
            .target_sector_weight
            .zip(row.etf_weight)
            .map(|(v, w)| v - w);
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
