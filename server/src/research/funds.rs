//! iShares 전체 보유내역과 네이버 증권의 국내·미국 상장 ETF 상위 구성종목을 읽는다.
use super::{Basket, Holding, benchmark, catalog, download, is_etf_code, local_symbol, parse_csv};
use anyhow::{Context, Result, ensure};
use reqwest::Url;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

type Snapshot = Arc<(Basket, Value)>;
type FundCache = BTreeMap<String, (Instant, Snapshot)>;
static CACHE: LazyLock<Mutex<FundCache>> = LazyLock::new(Mutex::default);

#[cfg(test)]
pub(crate) async fn cache_test_fund(symbol: &str, csv: &[u8]) {
    let fund = json!({"name":"테스트 ETF","holdings_url":"https://example.com/test.csv"});
    let snapshot = Arc::new((parse_csv(csv).unwrap(), fund));
    CACHE.lock().await.insert(
        symbol.into(),
        (Instant::now() + Duration::from_secs(60), snapshot),
    );
}

// 웹 탭을 전환하거나 원장을 새로 읽어도 ETF 원본만 재사용한다. 사용자별 비교값은 매번 계산한다.
pub(super) async fn cached(symbol: &str) -> Result<Snapshot> {
    {
        let mut cache = CACHE.lock().await;
        cache.retain(|_, (until, _)| *until > Instant::now());
        if let Some((_, snapshot)) = cache.get(symbol) {
            return Ok(snapshot.clone());
        }
    }
    let snapshot = Arc::new(fetch(symbol).await?);
    CACHE.lock().await.insert(
        symbol.into(),
        (Instant::now() + Duration::from_secs(1800), snapshot.clone()),
    );
    Ok(snapshot)
}

fn parse_components(data: &Value, domestic: bool) -> Result<Basket> {
    let result = &data["result"];
    let group = if domestic {
        result
    } else {
        &result["components"]
    };
    let items = group["items"]
        .as_array()
        .context("ETF 구성종목을 읽지 못했습니다")?;
    let date = group["baseDate"]
        .as_str()
        .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .map(|d| d.to_string());
    let mut missing_weights = 0;
    let mut stocks = Vec::new();
    for row in items.iter().take(10) {
        let info = &row["priceInfo"];
        let (symbol, exchange) = match row["productType"].as_str() {
            Some("domestic") => (&row["itemCode"], &info["marketType"]),
            Some("foreign") => (&info["symbolCode"], &info["stockExchangeType"]),
            // 기타 항목도 개별 시세에 일치하는 상장 종목이 있는지 확인한다.
            _ => (&Value::Null, &Value::Null),
        };
        let weight = row["weight"].as_f64().filter(|w| w.is_finite());
        if weight.is_none() {
            missing_weights += 1;
        }
        stocks.push(Holding {
            name: row["itemName"]
                .as_str()
                .context("ETF 구성종목 이름이 없습니다")?
                .trim()
                .into(),
            symbol: symbol
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_ascii_uppercase(),
            exchange: exchange.as_str().unwrap_or_default().into(),
            weight,
        });
    }
    ensure!(!stocks.is_empty(), "공개된 ETF 상위 구성종목이 없습니다");
    Ok(Basket {
        source: "네이버 증권",
        date,
        stocks,
        other_weight: None,
        missing_weights,
    })
}

fn name_key(name: &str) -> String {
    name.replace('.', "").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn search_candidate<'a>(data: &'a Value, name: &str, exchange: &str) -> Option<&'a Value> {
    let mut matches = data["result"]["items"].as_array()?.iter().filter(|item| {
        matches!(item["stockEndType"].as_str(), Some("stock" | "etf"))
            && item["name"].as_str().is_some_and(|n| name_key(n) == name)
            && (exchange.is_empty() || item["typeCode"].as_str() == Some(exchange))
    });
    let candidate = matches.next()?;
    matches.next().is_none().then_some(candidate)
}

fn quote_identity(quote: &Value, candidate: &Value, name: &str) -> Option<(String, String)> {
    let symbol = quote["symbolCode"].as_str().or_else(|| quote["itemCode"].as_str())?.trim();
    let exchange = quote["stockExchangeName"].as_str()?;
    let same_name = ["stockName", "stockNameEng"].into_iter()
        .filter_map(|field| quote[field].as_str())
        .any(|n| name_key(n) == name);
    if !same_name
        || candidate["code"].as_str() != Some(symbol)
        || candidate["typeCode"].as_str() != Some(exchange)
        || candidate["reutersCode"] != quote["reutersCode"]
        || candidate["stockEndType"] != quote["stockEndType"]
        || quote["tradeStopType"]["name"].as_str() != Some("TRADING")
    {
        return None;
    }
    Some((symbol.to_ascii_uppercase(), exchange.into()))
}

async fn resolve_ticker(mut holding: Holding) -> Option<Holding> {
    let name = name_key(&holding.name);
    if name.is_empty() {
        return None;
    }
    let mut url = Url::parse("https://m.stock.naver.com/front-api/search/autoComplete").ok()?;
    url.query_pairs_mut().append_pair("query", &holding.name).append_pair("target", "stock");
    let data = serde_json::from_slice(&download(url.as_str()).await.ok()?).ok()?;
    let candidate = search_candidate(&data, &name, &holding.exchange)?;
    let code = candidate["reutersCode"].as_str()?;
    if code.len() > 24 || code.split('.').any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric())) {
        return None;
    }
    let host = if candidate["nationCode"].as_str() == Some("KOR") {
        "https://m.stock.naver.com/api"
    } else {
        "https://api.stock.naver.com"
    };
    let quote = serde_json::from_slice(&download(&format!("{host}/stock/{code}/basic")).await.ok()?).ok()?;
    (holding.symbol, holding.exchange) = quote_identity(&quote, candidate, &name)?;
    local_symbol(&holding)?;
    Some(holding)
}

async fn fill_missing_tickers(basket: &mut Basket) {
    let mut lookups = JoinSet::new();
    for (index, holding) in basket.stocks.iter().enumerate().filter(|(_, h)| h.symbol.is_empty()) {
        let holding = holding.clone();
        lookups.spawn(async move {
            // 추가 조회가 지연되면 해당 티커만 비워 두고 ETF 비교를 계속 제공한다.
            let resolved = tokio::time::timeout(Duration::from_secs(4), resolve_ticker(holding)).await;
            (index, resolved.ok().flatten())
        });
    }
    while let Some(result) = lookups.join_next().await {
        if let Ok((index, Some(holding))) = result {
            basket.stocks[index] = holding;
        }
    }
}

pub(super) async fn fetch(input: &str) -> Result<(Basket, Value)> {
    let symbol = input.trim().to_ascii_uppercase();
    if !is_etf_code(&symbol) || super::FUNDS.iter().any(|f| f.symbol == symbol) {
        let (url, fund) = benchmark(input)?;
        let bytes = download(&url)
            .await
            .context("iShares 보유내역을 불러오지 못했습니다")?;
        return Ok((parse_csv(&bytes)?, fund));
    }

    let catalog = catalog::catalog().await;
    let fund = catalog
        .by_symbol
        .get(&symbol)
        .context("상장 명부에서 ETF를 찾지 못했습니다. 코드 또는 명부 조회 상태를 확인하세요")?;
    let domestic = fund.market == "KRX";
    let code = if fund.market == "NASDAQ" {
        format!("{symbol}.O")
    } else {
        symbol.clone()
    };
    let (path, page) = if domestic {
        (
            "domestic/etf/component/list",
            format!("domestic/stock/{symbol}/total"),
        )
    } else {
        (
            "foreign/etf/portfolio",
            format!("worldstock/etf/{code}/total"),
        )
    };
    let url = format!("https://m.stock.naver.com/front-api/stock/{path}?code={code}");
    let bytes = download(&url)
        .await
        .context("ETF 구성종목을 불러오지 못했습니다")?;
    let mut basket = parse_components(&serde_json::from_slice(&bytes)?, domestic)?;
    fill_missing_tickers(&mut basket).await;
    Ok((
        basket,
        json!({"symbol":symbol, "name":fund.name, "market":fund.market,
        "product_url":format!("https://m.stock.naver.com/{page}"), "holdings_url":url}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn krx_holdings_keep_reported_weights_without_renormalizing() {
        let data = json!({"result":{"totalCount":201,"items":[
            {"productType":"domestic","itemName":"국내","itemCode":"005930","weight":15.3,"priceInfo":{"marketType":"KOSPI"}},
            {"productType":"foreign","itemName":"해외","itemCode":"AAA.O","weight":3.1,"priceInfo":{"symbolCode":"AAA","stockExchangeType":"NASDAQ"}},
            {"productType":"etc","itemName":"선물","weight":2.5}
        ]}});
        let basket = parse_components(&data, true).unwrap();
        assert_eq!(basket.date, None);
        assert_eq!(basket.other_weight, None);
        assert_eq!(basket.stocks[0].weight, Some(15.3));
        assert_eq!(
            local_symbol(&basket.stocks[0]).as_deref(),
            Some("005930.KS")
        );
        assert_eq!(local_symbol(&basket.stocks[1]).as_deref(), Some("AAA"));
        assert!(local_symbol(&basket.stocks[2]).is_none());
    }

    #[test]
    fn us_holdings_respect_as_of_date_and_unknown_markets() {
        let data = json!({"result":{"components":{"baseDate":"2026-11-30","items":[
            {"productType":"foreign","itemName":"A","weight":7.1,"priceInfo":{"symbolCode":"BRK B","stockExchangeType":"NYSE"}},
            {"productType":"foreign","itemName":"B","priceInfo":{"symbolCode":"VWS","stockExchangeType":"NASDAQ Copenhagen"}}
        ]}}});
        let basket = parse_components(&data, false).unwrap();
        assert_eq!(basket.date.as_deref(), Some("2026-11-30"));
        assert_eq!(basket.missing_weights, 1);
        assert_eq!(local_symbol(&basket.stocks[0]).as_deref(), Some("BRK.B"));
        assert!(local_symbol(&basket.stocks[1]).is_none());
        assert!(parse_components(&json!({"result":{"components":{"items":[]}}}), false).is_err());
    }

    #[test]
    fn missing_ticker_requires_one_exact_name_and_a_matching_active_quote() {
        let qiagen = json!({
            "name":"QIAGEN N.V.", "code":"QGEN", "typeCode":"NYSE",
            "reutersCode":"QGEN.K", "stockEndType":"stock"
        });
        let differently_listed = json!({
            "name":"QIAGEN N.V.", "code":"QIA", "typeCode":"FRANKFURT",
            "reutersCode":"QIA.DE", "stockEndType":"stock"
        });
        let data = json!({"result":{"items":[qiagen.clone(), differently_listed]}});
        let name = name_key("Qiagen NV");
        assert!(search_candidate(&data, &name, "").is_none());
        assert_eq!(search_candidate(&data, &name, "NYSE"), Some(&qiagen));

        let data = json!({"result":{"items":[qiagen]}});
        assert!(search_candidate(&data, &name_key("Qiagen NV ADR"), "").is_none());
        assert!(search_candidate(&data, &name_key("Bio-Techne Corporation"), "").is_none());
        let candidate = search_candidate(&data, &name, "").unwrap();
        let mut quote = json!({
            "stockName":"퀴아젠", "stockNameEng":"QIAGEN N.V.", "symbolCode":"QGEN",
            "stockExchangeName":"NYSE", "reutersCode":"QGEN.K", "stockEndType":"stock",
            "tradeStopType":{"name":"TRADING"}
        });
        assert_eq!(quote_identity(&quote, candidate, &name), Some(("QGEN".into(), "NYSE".into())));
        quote["stockNameEng"] = json!("QIAGEN N.V. ADR");
        assert!(quote_identity(&quote, candidate, &name).is_none());
        quote["stockNameEng"] = json!("QIAGEN N.V.");
        quote["tradeStopType"]["name"] = json!("STOP");
        assert!(quote_identity(&quote, candidate, &name).is_none());
    }
}
