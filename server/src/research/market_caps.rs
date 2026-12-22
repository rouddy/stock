//! 보유 기업의 원화 시가총액과 섹터 배정액을 같은 종목 집합 안에서 비교한다.
use super::{catalog, download};
use crate::{model::Portfolio, summary};
use anyhow::{Context, Result};
use async_graphql::SimpleObject;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::LazyLock,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[derive(SimpleObject)]
pub struct SectorMarketCaps {
    /// 시총을 확인한 종목들이 섹터 평가액에서 차지하는 비중(%)
    pub coverage: f64,
    pub rows: Vec<MarketCapRow>,
    pub incomplete: bool,
}

#[derive(SimpleObject)]
pub struct MarketCapRow {
    /// 같은 상장 종목의 거래소 접미사 유무가 다른 경우 한 행으로 합산한다.
    pub stock_ids: Vec<i64>,
    pub market_cap_krw: f64,
    pub as_of: String,
    pub market_cap_weight: f64,
    /// 비교 가능한 종목에 배정한 금액 합계 대비 비중(%)
    pub holding_weight: f64,
    /// 보유 비중 − 시총 비중(%p)
    pub diff_pp: f64,
    /// 보유 비중 ÷ 시총 비중
    pub multiple: f64,
}

#[derive(Clone)]
struct Cap {
    krw: f64,
    date: String,
}

#[derive(Default)]
struct Position {
    ids: Vec<i64>,
    weight: f64,
}

fn compare(
    positions: BTreeMap<String, Position>,
    caps: &BTreeMap<String, Cap>,
    incomplete: bool,
) -> SectorMarketCaps {
    let covered: Vec<_> = positions
        .into_iter()
        .filter_map(|(key, pos)| {
            let cap = caps.get(&key)?;
            (pos.weight > 0.0 && cap.krw > 0.0 && cap.krw.is_finite()).then_some((pos, cap))
        })
        .collect();
    let coverage = covered.iter().map(|(p, _)| p.weight).sum::<f64>() + 0.0;
    let total: f64 = covered.iter().map(|(_, cap)| cap.krw).sum();
    let mut rows: Vec<_> = covered
        .into_iter()
        .map(|(p, cap)| {
            let holding_weight = p.weight / coverage * 100.0;
            let market_cap_weight = cap.krw / total * 100.0;
            MarketCapRow {
                stock_ids: p.ids,
                market_cap_krw: cap.krw,
                as_of: cap.date.clone(),
                market_cap_weight,
                holding_weight,
                diff_pp: holding_weight - market_cap_weight,
                multiple: holding_weight / market_cap_weight,
            }
        })
        .collect();
    rows.sort_by(|a, b| b.diff_pp.total_cmp(&a.diff_pp));
    SectorMarketCaps {
        coverage,
        rows,
        incomplete,
    }
}

// 외부 요청에는 허용한 시장의 종목코드만 넣는다. 같은 티커가 있는 해외 거래소는 접미사를 유지한다.
fn quote_codes(key: &str) -> Vec<String> {
    if super::domestic_code(key) {
        return vec![key.into()];
    }
    if let Some((base, exchange)) = key.rsplit_once('.') {
        if matches!(exchange, "T" | "HK" | "SS" | "SZ")
            && (1..=6).contains(&base.len())
            && base.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return vec![key.into()];
        }
        if (1..=5).contains(&base.len())
            && base.bytes().all(|b| b.is_ascii_uppercase())
            && matches!(exchange, "A" | "B" | "C")
        {
            let code = format!("{base}{}", exchange.to_ascii_lowercase());
            return vec![format!("{code}.K"), code];
        }
    } else if (1..=5).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_uppercase()) {
        return vec![format!("{key}.O"), key.into(), format!("{key}.K")];
    }
    Vec::new()
}

fn parse_caps(data: &Value, domestic: bool) -> Result<BTreeMap<String, Cap>> {
    let rows = data["datas"]
        .as_array()
        .context("시가총액 응답 형식 오류")?;
    let mut result = BTreeMap::new();
    for row in rows {
        let (key, amount) = if domestic {
            (&row["itemCode"], &row["marketValueFullRaw"])
        } else {
            (&row["reutersCode"], &row["marketValueKrwRaw"])
        };
        let krw = amount.as_f64().or_else(|| amount.as_str()?.parse().ok());
        if let (Some(key), Some(krw), Some(stamp)) =
            (key.as_str(), krw, row["localTradedAt"].as_str())
            && krw > 0.0
            && krw.is_finite()
            && let Ok(date) = chrono::DateTime::parse_from_rfc3339(stamp)
        {
            result.insert(
                key.to_owned(),
                Cap {
                    krw,
                    date: date.date_naive().to_string(),
                },
            );
        }
    }
    Ok(result)
}

async fn fetch_caps(keys: &[String], domestic: bool) -> Result<BTreeMap<String, Cap>> {
    let market = if domestic { "domestic" } else { "worldstock" };
    let codes: Vec<_> = keys.iter().flat_map(|key| quote_codes(key)).collect();
    let url = format!(
        "https://polling.finance.naver.com/api/realtime/{market}/stock/{}",
        codes.join(",")
    );
    let quotes = parse_caps(&serde_json::from_slice(&download(&url).await?)?, domestic)?;
    Ok(keys
        .iter()
        .filter_map(|key| {
            let cap = quote_codes(key).iter().find_map(|code| quotes.get(code))?;
            Some((key.clone(), cap.clone()))
        })
        .collect())
}

type Quotes = BTreeMap<String, (Instant, Option<Cap>)>;

async fn quotes(keys: Vec<String>, domestic: bool) -> (BTreeMap<String, Cap>, bool) {
    static CACHE: LazyLock<Mutex<Quotes>> = LazyLock::new(Mutex::default);
    let mut caps = BTreeMap::new();
    let mut missing = Vec::new();
    {
        let mut cache = CACHE.lock().await;
        cache.retain(|_, (until, _)| *until > Instant::now());
        for key in keys {
            if let Some((_, hit)) = cache.get(&key) {
                if let Some(cap) = hit {
                    caps.insert(key, cap.clone());
                }
            } else {
                missing.push(key);
            }
        }
    }
    let mut failed = false;
    for batch in missing.chunks(10) {
        let Ok(data) = fetch_caps(batch, domestic).await else {
            failed = true;
            break;
        };
        let mut cache = CACHE.lock().await;
        for key in batch {
            let cap = data.get(key).cloned();
            let ttl = Duration::from_secs(if cap.is_some() { 900 } else { 60 });
            cache.insert(key.clone(), (Instant::now() + ttl, cap));
        }
        caps.extend(data);
    }
    (caps, failed)
}

fn filter_funds(positions: &mut BTreeMap<String, Position>, etfs: &catalog::Catalog) -> bool {
    let missing_kr = etfs.unavailable.iter().any(|market| market == "KRX");
    let missing_us = etfs.unavailable.iter().any(|market| market != "KRX");
    let mut incomplete = false;
    positions.retain(|key, _| {
        if etfs.by_symbol.contains_key(key) {
            return false;
        }
        if super::domestic_code(key) {
            // 국내 시세는 ETF에도 marketValueFullRaw를 제공한다. 명부 없이는 시총으로 쓰지 않는다.
            incomplete |= missing_kr;
            return !missing_kr;
        }
        incomplete |= missing_us && !key.contains('.');
        true
    });
    incomplete
}

pub async fn analyze(p: &Portfolio, sector_id: i64) -> Result<SectorMarketCaps> {
    p.sector(sector_id).context("등록된 섹터를 지정하세요")?;
    let mut positions = BTreeMap::<String, Position>::new();
    for position in summary::sector_positions(p, sector_id) {
        if let Some(weight) = position.weight.filter(|w| *w > 0.0)
            && let Some(symbol) = p.stock(position.stock_id).and_then(|s| s.symbol.as_deref())
        {
            let key = super::canonical_symbol(symbol);
            if quote_codes(&key).is_empty() {
                continue;
            }
            let row = positions.entry(key).or_default();
            row.ids.push(position.stock_id);
            row.weight += weight;
        }
    }
    if positions.is_empty() {
        return Ok(compare(positions, &BTreeMap::new(), false));
    }
    // 펀드의 순자산 규모를 기업의 시가총액과 비교하지 않는다.
    let etfs = catalog::catalog().await;
    let missing_catalog = filter_funds(&mut positions, &etfs);
    let (kr, overseas): (Vec<_>, Vec<_>) = positions
        .keys()
        .cloned()
        .partition(|key| super::domestic_code(key));
    let ((mut caps, kr_error), (global, global_error)) =
        tokio::join!(quotes(kr, true), quotes(overseas, false));
    caps.extend(global);
    Ok(compare(
        positions,
        &caps,
        missing_catalog || kr_error || global_error,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_missing_krx_directory_cannot_mix_fund_assets_into_company_values() {
        let mut positions = BTreeMap::from([
            ("069500".into(), Position::default()),
            ("SOXX".into(), Position::default()),
            ("NVDA".into(), Position::default()),
        ]);
        let etfs = catalog::Catalog {
            unavailable: vec!["KRX".into()],
            by_symbol: BTreeMap::from([(
                "SOXX".into(),
                catalog::ListedEtf {
                    symbol: "SOXX".into(),
                    name: "반도체".into(),
                    market: "NASDAQ".into(),
                    objective: None,
                },
            )]),
        };
        assert!(filter_funds(&mut positions, &etfs));
        assert_eq!(positions.keys().collect::<Vec<_>>(), ["NVDA"]);
        assert!(!filter_funds(&mut positions, &etfs));
    }

    #[test]
    fn ratios_use_the_same_covered_companies_and_keep_sector_coverage() {
        let positions = BTreeMap::from([
            (
                "AAA".into(),
                Position {
                    ids: vec![1, 2],
                    weight: 40.0,
                },
            ),
            (
                "BBB".into(),
                Position {
                    ids: vec![3],
                    weight: 40.0,
                },
            ),
            (
                "CCC".into(),
                Position {
                    ids: vec![4],
                    weight: 20.0,
                },
            ),
        ]);
        let cap = |krw| Cap {
            krw,
            date: "2026-12-01".into(),
        };
        let caps = BTreeMap::from([
            ("AAA".into(), cap(100.0)),
            ("BBB".into(), cap(900.0)),
            ("CCC".into(), cap(0.0)),
            ("관심".into(), cap(10_000.0)),
        ]);
        let result = compare(positions, &caps, false);
        assert_eq!(result.coverage, 80.0);
        assert_eq!(result.rows.len(), 2);
        let small = &result.rows[0];
        assert_eq!(small.stock_ids, [1, 2]);
        assert_eq!(small.market_cap_weight, 10.0);
        assert_eq!(small.holding_weight, 50.0);
        assert_eq!(small.multiple, 5.0);
        assert_eq!(small.diff_pp, 40.0);
        assert_eq!(result.rows[1].diff_pp, -40.0);
        assert!(compare(BTreeMap::new(), &caps, false).rows.is_empty());
    }

    #[test]
    fn uses_only_krw_caps_and_valid_exchange_codes() {
        let date = "2026-12-01T16:00:00-05:00";
        let foreign = json!({"datas":[
            {"reutersCode":"NVDA.O","marketValueKrwRaw":"1500000","marketValueFullRaw":"1000","localTradedAt":date},
            {"reutersCode":"QQQ.O","marketValueFullRaw":"500","localTradedAt":date},
            {"reutersCode":"X","marketValueKrwRaw":"NaN","localTradedAt":date}
        ]});
        let caps = parse_caps(&foreign, false).unwrap();
        assert_eq!(caps.len(), 1);
        assert_eq!(caps["NVDA.O"].krw, 1_500_000.0);
        assert_eq!(caps["NVDA.O"].date, "2026-12-01");
        let domestic =
            json!({"datas":[{"itemCode":"005930","marketValueFullRaw":900,"localTradedAt":date}]});
        assert_eq!(parse_caps(&domestic, true).unwrap()["005930"].krw, 900.0);
        assert_eq!(
            quote_codes(&super::super::canonical_symbol("005930.KS")),
            ["005930"]
        );
        assert_eq!(quote_codes("7974.T"), ["7974.T"]);
        assert_eq!(quote_codes("BRK.B")[1], "BRKb");
        assert_eq!(super::super::canonical_symbol("brk-b.nys"), "BRK.B");
        assert_eq!(super::super::canonical_symbol("BRK B"), "BRK.B");
        assert_eq!(super::super::canonical_symbol("00700.HKS"), "0700.HK");
        assert_eq!(super::super::canonical_symbol("700.HK"), "0700.HK");
        for bad in ["", "AAA,BBB", "A/B", "A?B", "A.SW", "../123"] {
            assert!(quote_codes(bad).is_empty());
        }
    }
}
