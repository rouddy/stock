//! 운용사 공개 보유내역과 로컬 섹터 목표를 같은 분모로 비교한다.
pub mod catalog;
mod funds;
pub mod market_caps;

use crate::{kb, model, summary};
use anyhow::{Context, Result, ensure};
use crate::portfolio_db::PortfolioDb;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::{sync::LazyLock, time::Duration};

// 공개 시세·상품 자료만 조회한다. 계좌 정보와 증권사 인증 헤더를 보내지 않는다.
static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(kb::http_client);

async fn download(url: &str) -> Result<Vec<u8>> {
    let response = CLIENT.get(url).timeout(Duration::from_secs(8)).send().await?;
    kb::limited_body(response, 4 * 1024 * 1024).await
}

fn domestic_code(code: &str) -> bool {
    code.len() == 6 && code.as_bytes()[0].is_ascii_digit() && code.bytes().all(|c| c.is_ascii_alphanumeric())
}

pub fn is_etf_code(code: &str) -> bool {
    ((1..=5).contains(&code.len()) && code.bytes().all(|c| c.is_ascii_uppercase())) || domestic_code(code)
}

// 수입된 종목코드와 거래소 접미사가 있는 코드의 비교 키. 원장의 티커 자체는 바꾸지 않는다.
pub fn canonical_symbol(symbol: &str) -> String {
    let symbol = symbol.trim().to_ascii_uppercase();
    match symbol.rsplit_once('.') {
        Some((base, "KS" | "KQ")) if domestic_code(base) => base.into(),
        Some((base, "NAS" | "NASDAQ" | "NYS" | "NYSE" | "AMX" | "AMEX")) => base.into(),
        Some((base, "TSE")) => format!("{base}.T"),
        Some((base, "HKS")) => format!("{base}.HK"),
        Some((base, "SHS")) => format!("{base}.SS"),
        Some((base, "SZS")) => format!("{base}.SZ"),
        _ => symbol.replace('-', "."),
    }
}

#[derive(Serialize)]
pub struct Benchmark {
    pub symbol: &'static str,
    name: &'static str,
    objective: &'static str,
    holdings_url: &'static str,
}

pub const FUNDS: &[Benchmark] = &[
    Benchmark {
        symbol: "SOXX",
        name: "iShares Semiconductor ETF",
        objective: "미국 상장 반도체 기업, 반도체 설계·제조·장비",
        holdings_url: "https://www.ishares.com/us/products/239705/ishares-semiconductor-etf/latest-holdings.csv",
    },
    Benchmark {
        symbol: "ICLN",
        name: "iShares Global Clean Energy ETF",
        objective: "글로벌 청정에너지 전환, 재생에너지 생산과 관련 기술·장비",
        holdings_url: "https://www.ishares.com/us/products/239738/ishares-global-clean-energy-etf/latest-holdings.csv",
    },
    Benchmark {
        symbol: "IVV",
        name: "iShares Core S&P 500 ETF",
        objective: "미국 대형주 전반, S&P 500 시장 대표 지수",
        holdings_url: "https://www.ishares.com/us/products/239726/ishares-core-sp-500-etf/latest-holdings.csv",
    },
];

pub fn sector<'a>(p: &'a model::Portfolio, name: &str) -> Result<&'a model::Sector> {
    p.sectors
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(name.trim()))
        .context("등록된 주 섹터를 지정하세요")
}
pub fn sector_budget(p: &model::Portfolio, s: &model::Sector) -> Result<f64> {
    Ok(p.asset_class(model::EQUITY).context("equity 자산군 누락")?.target_weight * s.target_weight / 100.0)
}

struct Holding {
    name: String,
    symbol: String,
    exchange: String,
    weight: Option<f64>,
}
struct Basket {
    source: &'static str,
    date: Option<String>,
    stocks: Vec<Holding>,
    // 전체 명세가 공개된 경우에만 주식 외 비중을 알 수 있다.
    other_weight: Option<f64>,
    missing_weights: usize,
}

fn parse_csv(bytes: &[u8]) -> Result<Basket> {
    let mut csv = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(bytes);
    let mut records = csv.records();
    let mut date = None;
    let headers = loop {
        let row = records.next().context("ETF CSV 열 제목을 찾을 수 없습니다")??;
        match row.get(0) {
            Some("Fund Holdings as of") => {
                date = row
                    .get(1)
                    .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%b %e, %Y").ok())
            }
            Some("Ticker") => break row,
            _ => (),
        }
    };
    let index = |key: &str| {
        headers
            .iter()
            .position(|v| v == key)
            .with_context(|| format!("ETF CSV 필드 누락: {key}"))
    };
    let (name, weight, class, exchange) = (
        index("Name")?,
        index("Weight (%)").or_else(|_| index("Market Weight"))?,
        index("Asset Class")?,
        index("Exchange")?,
    );
    let mut stocks = Vec::new();
    let mut other_weight = 0.0;
    let mut missing_weights = 0;
    for record in records {
        let row = record?;
        if row.len() == 1 && !stocks.is_empty() {
            break;
        }
        ensure!(row.len() == headers.len(), "ETF 보유내역 행의 열 수가 다릅니다");
        let weight = match &row[weight] {
            "-" | "--" | "" | "N/A" => {
                missing_weights += 1;
                None
            }
            raw => {
                let w: f64 = raw.parse().context("ETF 편입 비중 형식 오류")?;
                ensure!(w.is_finite(), "ETF 편입 비중 오류");
                Some(w)
            }
        };
        if row[class].eq_ignore_ascii_case("equity") {
            stocks.push(Holding {
                symbol: row[0].to_ascii_uppercase(),
                name: row[name].into(),
                exchange: row[exchange].into(),
                weight,
            });
        } else if let Some(w) = weight {
            other_weight += w;
        }
    }
    ensure!(!stocks.is_empty(), "ETF 주식 보유내역이 비어 있습니다");
    Ok(Basket {
        source: "iShares",
        date: Some(date.context("ETF 보유내역 기준일 누락")?.to_string()),
        stocks,
        other_weight: Some(other_weight),
        missing_weights,
    })
}

// 거래소가 다른 동명 티커를 같은 주식으로 취급하지 않는다.
fn local_symbol(h: &Holding) -> Option<String> {
    let code = h.symbol.replace([' ', '-'], ".");
    if code.len() > 12 || code.split('.').any(|s| s.is_empty() || !s.bytes().all(|c| c.is_ascii_alphanumeric())) {
        return None;
    }
    let ex = h.exchange.to_ascii_uppercase();
    let suffix = if ex == "NASDAQ" || ex.starts_with("NASDAQ STOCK") || ex.contains("NYSE")
        || ex.contains("NEW YORK STOCK EXCHANGE") || ex == "CBOE" || ex == "AMEX"
    {
        ""
    } else if ex.contains("TOKYO") {
        ".T"
    } else if ex.contains("KOSDAQ") {
        ".KQ"
    } else if ex.contains("KOREA") || ex == "KOSPI" {
        ".KS"
    } else if ex.contains("HONG KONG") || ex == "HONG_KONG" {
        ".HK"
    } else if ex.contains("SHANGHAI") {
        ".SS"
    } else if ex.contains("SHENZHEN") {
        ".SZ"
    } else {
        return None;
    };
    Some(format!("{code}{suffix}"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Comparison {
    sector: String,
    etf: String,
    offset: Option<usize>,
    limit: Option<usize>,
}

fn benchmark(input: &str) -> Result<(String, Value)> {
    if let Some(fund) = FUNDS.iter().find(|f| f.symbol.eq_ignore_ascii_case(input.trim())) {
        return Ok((fund.holdings_url.to_owned(), serde_json::to_value(fund)?));
    }
    // 항상 동일한 운용사 호스트와 고정 파일명으로 요청한다. 자격증명을 보내지 않는다.
    let product = input
        .trim()
        .trim_end_matches('/')
        .strip_prefix("https://www.ishares.com/us/products/")
        .context("지원 ETF 코드 또는 iShares 미국 상품 페이지 주소를 지정하세요")?;
    let (id, slug) = product.split_once('/').context("iShares 상품 경로 오류")?;
    ensure!(
        id.len() == 6
            && id.bytes().all(|v| v.is_ascii_digit())
            && !slug.is_empty()
            && slug.len() <= 160
            && slug.bytes().all(|v| v.is_ascii_alphanumeric() || v == b'-'),
        "iShares 상품 경로 오류"
    );
    let product_url = format!("https://www.ishares.com/us/products/{id}/{slug}");
    let url = format!("{product_url}/latest-holdings.csv");
    Ok((url.clone(), json!({"product_url":product_url,"holdings_url":url})))
}

pub async fn compare(db: &PortfolioDb, args: Comparison) -> Result<Value> {
    let limit = args.limit.unwrap_or(50);
    ensure!((1..=200).contains(&limit), "limit은 1~200입니다");
    let p = model::load_snapshot(db).await?;
    let s = sector(&p, &args.sector)?;
    let (basket, fund) = funds::fetch(&args.etf).await?;
    compare_basket(&p, s, &basket, fund, limit, args.offset.unwrap_or(0))
}

fn compare_basket(
    p: &model::Portfolio,
    s: &model::Sector,
    basket: &Basket,
    fund: Value,
    limit: usize,
    offset: usize,
) -> Result<Value> {
    let budget = sector_budget(p, s)?;
    let weights: BTreeMap<_, _> = summary::sector_positions(p, s.id)
        .into_iter().filter_map(|pos| Some((pos.stock_id, pos.weight?))).collect();
    let mut members: BTreeMap<String, (&str, Option<f64>)> = BTreeMap::new();
    let mut rows = Vec::new();
    for holding in &basket.stocks {
        if let Some(key) = local_symbol(holding) {
            let row = members.entry(canonical_symbol(&key)).or_insert((&holding.name, Some(0.0)));
            row.1 = row.1.zip(holding.weight).map(|(sum, w)| sum + w);
        } else {
            rows.push(json!({"name":holding.name,"symbol":holding.symbol,"exchange":holding.exchange,"etf_weight":holding.weight,"match_status":"unresolved","current_sector_weight":null,"target_sector_weight":null,"diff_pp":null}));
        }
    }
    for (stock, fraction) in summary::stock_views(p).into_iter().filter_map(|stock| {
        let fraction = stock.sector_allocations.iter().find(|a| a.sector == s.name)?.weight / 100.0;
        Some((stock, fraction))
    }) {
        let matched = stock.symbol.as_ref().and_then(|key| members.remove(&canonical_symbol(key)));
        let weight = matched.and_then(|(_, weight)| weight);
        let target = stock.target_weight.filter(|_| budget > 0.0).map(|w| 100.0 * w * fraction / budget);
        rows.push(json!({"name":stock.name,"symbol":stock.symbol,"id":stock.id,"held":stock.held,"etf_weight":weight,
            "match_status":if matched.is_some(){"matched"}else if basket.other_weight.is_none(){"outside_top_10"}else{"portfolio_only"},
            "current_sector_weight":(!weights.is_empty()).then(||weights.get(&stock.id).copied().unwrap_or(0.0)),"target_sector_weight":target,
            "diff_pp":target.zip(weight).map(|(t,w)|t-w)}));
    }
    for (symbol, (name, weight)) in members {
        rows.push(json!({"name":name,"symbol":symbol,"etf_weight":weight,"match_status":"etf_only",
            "tracked_stock_id":p.stocks.iter().find(|s|s.symbol.as_deref().is_some_and(|code|canonical_symbol(code)==symbol)).map(|s|s.id),
            "current_sector_weight":(!weights.is_empty()).then_some(0),"target_sector_weight":(budget>0.0).then_some(0),"diff_pp":weight.filter(|_|budget>0.0).map(|v|-v)}));
    }
    rows.sort_by(|a, b| {
        b["etf_weight"]
            .as_f64()
            .unwrap_or(-1.0)
            .total_cmp(&a["etf_weight"].as_f64().unwrap_or(-1.0))
    });
    let count = rows.len();
    Ok(
        json!({"source":basket.source,"benchmark":fund,"as_of":basket.date,"valuation_date":p.settings.valuation_date,
        "top_10_only":basket.other_weight.is_none(),
        "sector":s.name,"description":s.description,"non_equity_weight":basket.other_weight,"missing_weight_count":basket.missing_weights,"count":count,
        "next_offset":offset.checked_add(limit).filter(|v|*v<count),"rows":rows.into_iter().skip(offset).take(limit).collect::<Vec<_>>() }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn etf_comparison_scales_current_and_target_weights_by_sector_contribution() {
        use crate::ops;

        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::connect(&dir.path().join("test.db")).await.unwrap();
        ops::upsert_asset_classes(&db, vec![serde_json::from_value(
            json!({"code":"equity","target_weight":100}),
        ).unwrap()]).await.unwrap();
        ops::upsert_sectors(&db, vec![serde_json::from_value(
            json!({"name":"AI","target_weight":40}),
        ).unwrap()]).await.unwrap();
        let stocks = [
            json!({"name":"혼합 종목","symbol":"AAA","asset_class":"equity","target_weight":40,
                "sector_allocations":[{"sector":"AI","weight":25}]}),
            json!({"name":"단일 섹터 종목","symbol":"BBB","asset_class":"equity","sector":"AI"}),
        ].into_iter().map(|item| serde_json::from_value(item).unwrap()).collect();
        let ids = ops::upsert_stocks(&db, stocks).await.unwrap().ids;
        let holdings = ids.into_iter().map(|id| {
            serde_json::from_value(json!({"stock_id":id,"market_value":400.0})).unwrap()
        }).collect();
        ops::upsert_holdings(&db, holdings).await.unwrap();
        let portfolio = model::load_snapshot(&db).await.unwrap();
        let positions = &summary::compute(&portfolio).sectors[0].positions;
        assert_eq!(positions.len(), 2);
        assert_eq!(positions[0].value_krw, 400.0);
        assert_eq!(positions[1].value_krw, 100.0);
        assert_eq!(positions[1].weight, Some(20.0));
        let basket = parse_csv(b"Fund Holdings as of,\"Nov 27, 2026\"\nTicker,Name,Asset Class,Exchange,Weight (%)\nAAA,Company,Equity,NASDAQ,70\nBBB,Other,Equity,NASDAQ,30\n").unwrap();
        let result = compare_basket(&portfolio, sector(&portfolio, "AI").unwrap(), &basket, Value::Null, 50, 0).unwrap();
        assert_eq!(result["rows"][0]["symbol"], "AAA");
        assert_eq!(result["rows"][0]["current_sector_weight"], 20.0);
        assert_eq!(result["rows"][0]["target_sector_weight"], 25.0);
        assert_eq!(result["rows"][1]["current_sector_weight"], 80.0);
    }

    #[test]
    fn unpublished_weights_and_product_urls() {
        let csv=b"Fund Holdings as of,\"Nov 27, 2026\"\nTicker,Name,Asset Class,Exchange,Market Weight\nAAA,Company,Equity,NASDAQ,-\nUSD,Cash,Cash,-,2.1\n";
        let basket = parse_csv(csv).unwrap();
        assert_eq!(basket.missing_weights, 1);
        assert!(basket.stocks[0].weight.is_none());
        let product = "https://www.ishares.com/us/products/239705/ishares-semiconductor-etf";
        assert_eq!(benchmark(product).unwrap().0, format!("{product}/latest-holdings.csv"));
        assert!(benchmark("https://example.com/us/products/239705/fund").is_err());
        assert!(benchmark(&format!("{product}/../file")).is_err());
    }
    #[test]
    fn csv_preserves_date_cash_and_exchange() {
        let b=parse_csv(b"Demo ETF\nFund Holdings as of,\"Nov 27, 2026\"\nTicker,Name,Sector,Asset Class,Exchange,Weight (%)\nAAA,\"AA, Inc\",IT,Equity,NASDAQ,95.3\nUSD,Cash,Cash,Cash,-,4.7\n").unwrap();
        assert_eq!(b.date.as_deref(), Some("2026-11-27"));
        assert_eq!(local_symbol(&b.stocks[0]).as_deref(), Some("AAA"));
        assert_eq!(b.other_weight, Some(4.7));
        assert!(parse_csv(b"<html>maintenance</html>").is_err());
    }
}
