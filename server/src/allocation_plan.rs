//! 섹터 내부 비중 변경안. 확정 시 같은 트랜잭션에서 미리보기의 전제와 합계를 재검증한다.
use crate::{model, ops, research};
use anyhow::{Context, Result, ensure};
use crate::portfolio_db::PortfolioDb;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    sector: String,
    stocks: Vec<Item>,
    pub preview_id: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: Option<i64>,
    symbol: Option<String>,
    name: Option<String>,
    weight_in_sector: f64,
}

pub async fn run(db: &PortfolioDb, plan: Plan, apply: bool) -> Result<Value> {
    ensure!(!plan.stocks.is_empty() && plan.stocks.len() <= 200, "stocks는 1~200개입니다");
    let txn = if apply { db.begin_write().await? } else { db.begin().await? };
    let p = model::load_portfolio(&txn).await?;
    let sector = research::sector(&p, &plan.sector)?;
    let budget = research::sector_budget(&p, sector)?;
    ensure!(budget > 0.0, "양수인 주식·섹터 목표를 먼저 설정하세요");
    let target_in_total = |sector_id| {
        p.stocks.iter().filter_map(|s| {
            s.target_weight.map(|target| target * s.sector_fraction(sector_id))
        }).sum::<f64>()
    };
    let mut deltas = BTreeMap::<i64, f64>::new();
    let mut seen = HashSet::new();
    let mut changes = Vec::new();
    let mut writes = Vec::new();
    for item in &plan.stocks {
        ensure!(
            (0.0..=100.0).contains(&item.weight_in_sector),
            "섹터 내부 목표는 0~100%입니다"
        );
        let (id, name, symbol, before, allocations) = if let Some(id) = item.id {
            ensure!(item.name.is_none() && item.symbol.is_none(), "기존 종목은 id만 지정하세요");
            let s = p.stock(id).context("stocks.id를 찾을 수 없습니다")?;
            ensure!(
                s.sector_weights.contains_key(&sector.id),
                "이 섹터에 배정된 비중이 없습니다. 분류를 먼저 확인하세요"
            );
            (Some(id), s.name.clone(), s.symbol.clone(), s.target_weight, s.sector_weights.clone())
        } else {
            let symbol = item
                .symbol
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .context("신규 종목은 symbol이 필요합니다")?
                .to_ascii_uppercase();
            let name = item
                .name
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .context("신규 종목은 name이 필요합니다")?;
            ensure!(
                !p.stocks
                    .iter()
                    .any(|s| s.symbol.as_deref() == Some(&symbol) || (s.symbol.is_none() && s.name.eq_ignore_ascii_case(name))),
                "이미 등록된 종목은 stocks.id를 지정하세요"
            );
            (None, name.to_owned(), Some(symbol), None, [(sector.id, 100.0)].into())
        };
        ensure!(seen.insert((id, symbol.clone())), "중복 종목입니다");
        let fraction = allocations[&sector.id] / 100.0;
        let after = budget * (item.weight_in_sector / 100.0) / fraction;
        ensure!(
            after <= 100.0 + model::SECTOR_WEIGHT_EPSILON,
            "'{name}'의 섹터 기여 비중으로 환산한 전체 종목 목표({after:.4}%)가 100%를 초과합니다"
        );
        let after = after.min(100.0);
        for (&sector_id, &weight) in &allocations {
            *deltas.entry(sector_id).or_default() += (after - before.unwrap_or(0.0)) * (weight / 100.0);
        }
        changes.push(
            json!({"id":id,"name":name,"symbol":symbol,"before_total_weight":before,"after_total_weight":after,
            "before_sector_weight":before.map(|w|w*fraction/budget*100.0),"after_sector_weight":item.weight_in_sector,
            "sector_allocations":model::named_sector_allocations(&allocations, &p.sectors)}),
        );
        writes.push(ops::StockInput {
            id,
            name: id.is_none().then_some(name),
            symbol: if id.is_none() { Some(symbol) } else { None },
            sector: id.is_none().then(|| Some(sector.name.clone())),
            asset_class: Some(model::EQUITY.to_owned()),
            target_weight: Some(Some(after)),
            ..Default::default()
        });
    }
    let total = target_in_total(sector.id) + deltas.remove(&sector.id).unwrap_or_default();
    ensure!(
        total <= budget + model::SECTOR_WEIGHT_EPSILON,
        "변경 후 종목 목표 합계({total:.4}%)가 섹터 예산({budget:.4}%)을 초과합니다. 줄일 기존 종목도 포함하세요"
    );
    let mut other_sectors = Vec::new();
    for (id, delta) in deltas {
        let affected = p.sector(id).context("섹터를 찾을 수 없습니다")?;
        let before = target_in_total(id);
        other_sectors.push(json!({
            "sector":affected.name,
            "before_allocated_weight_in_total":before,
            "after_allocated_weight_in_total":before + delta,
            "sector_target_in_total":research::sector_budget(&p, affected)?,
        }));
    }
    let mut proposal = json!({"sector":sector.name,"sector_id":sector.id,"description":sector.description,"sector_target_in_total":budget,
        "unallocated_weight_in_sector":((budget-total)/budget*100.0).max(0.0),"changes":changes,"other_sectors":other_sectors});
    let digest = ring::digest::digest(&ring::digest::SHA256, &serde_json::to_vec(&proposal)?);
    let preview_id: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    proposal["preview_id"] = json!(preview_id);
    if apply {
        ensure!(
            plan.preview_id.as_deref() == Some(&preview_id),
            "미리보기와 일치하지 않습니다. 새 변경안을 확인하고 승인하세요"
        );
        let mut warnings = Vec::new();
        let mut ids = Vec::new();
        for input in writes {
            ids.push(ops::upsert_stock_in_txn(&txn, input, &mut warnings).await?);
        }
        proposal["saved_ids"] = json!(ids);
        proposal["warnings"] = json!(warnings);
    }
    txn.commit().await?;
    Ok(proposal)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn apply_only_matching_preview_with_new_and_existing_stocks() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("test.db")).await.unwrap();
        let ac = |w| serde_json::from_value(json!({"code":"equity","target_weight":w})).unwrap();
        ops::upsert_asset_classes(&db, vec![ac(80)]).await.unwrap();
        ops::upsert_sectors(
            &db,
            vec![
                serde_json::from_value(json!({"name":"전력망","target_weight":25})).unwrap(),
                serde_json::from_value(json!({"name":"에너지","target_weight":25})).unwrap(),
            ],
        )
        .await
        .unwrap();
        let old = ops::upsert_stocks(
            &db,
            vec![
                serde_json::from_value(
                    json!({"symbol":"AAA","name":"기존","asset_class":"equity","target_weight":20,
                           "sector_allocations":[{"sector":"전력망","weight":50},{"sector":"에너지","weight":50}]}),
                )
                .unwrap(),
            ],
        )
        .await
        .unwrap()
        .ids[0];
        let mut args = json!({"sector":"전력망","stocks":[{"id":old,"weight_in_sector":60},{"name":"신규","symbol":"BBB","weight_in_sector":40}]});
        let preview = run(&db, serde_json::from_value(args.clone()).unwrap(), false).await.unwrap();
        assert_eq!(preview["changes"][0]["after_total_weight"], 24.0);
        assert_eq!(preview["other_sectors"][0]["sector"], "에너지");
        assert_eq!(preview["other_sectors"][0]["after_allocated_weight_in_total"], 12.0);
        assert_eq!(model::load_stocks(&db).await.unwrap().len(), 1);
        args["preview_id"] = preview["preview_id"].clone();
        ops::upsert_asset_classes(&db, vec![ac(75)]).await.unwrap();
        assert!(run(&db, serde_json::from_value(args.clone()).unwrap(), true).await.is_err());
        assert_eq!(model::load_stocks(&db).await.unwrap().len(), 1);
        ops::upsert_asset_classes(&db, vec![ac(80)]).await.unwrap();
        let result = run(&db, serde_json::from_value(args.clone()).unwrap(), true).await.unwrap();
        assert_eq!(result["saved_ids"].as_array().unwrap().len(), 2);
        let stocks = model::load_stocks(&db).await.unwrap();
        assert_eq!(stocks[0].target_weight, Some(24.0));
        assert_eq!(stocks[0].sector_weights.len(), 2);
        assert_eq!(stocks[1].target_weight, Some(8.0));
        assert!(run(&db, serde_json::from_value(args).unwrap(), true).await.is_err());
    }
}
