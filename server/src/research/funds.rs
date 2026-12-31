//! iShares 전체 보유내역과 네이버 증권·Roundhill의 상위 구성종목을 읽는다.
use super::{
    Basket, Holding, benchmark, catalog, download, is_etf_code, local_symbol, parse_csv, roundhill,
    source_unavailable, stocks,
};
use anyhow::{Context, Result, ensure};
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
    // 비중 미제공 응답은 비교 탭의 '다시 시도'에서 바로 새로 조회할 수 있게 한다.
    if !snapshot.0.has_weights() {
        return Ok(snapshot);
    }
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
    let data = stocks::autocomplete(&holding.name).await.ok()?;
    let candidate = search_candidate(&data, &name, &holding.exchange)?;
    let code = candidate["reutersCode"].as_str()?;
    let quote = stocks::quote(code).await.ok()??;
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

// 미국 상장 ETF 중에는 HUMN.K처럼 명부의 티커와 네이버 조회 코드가 다른 상품이 있다.
fn us_etf_code<'a>(data: &'a Value, symbol: &str) -> Option<&'a str> {
    let mut matches = data["result"]["items"].as_array()?.iter().filter(|item| {
        item["code"] == symbol && item["nationCode"] == "USA" && item["stockEndType"] == "etf"
    });
    let code = matches.next()?["reutersCode"].as_str()?;
    (matches.next().is_none() && matches!(code.strip_prefix(symbol), Some("" | ".O" | ".K")))
        .then_some(code)
}

async fn naver_components(fund: &catalog::ListedEtf, code: &str) -> Result<(Basket, Value)> {
    let domestic = fund.market == "KRX";
    let (path, page) = if domestic {
        (
            "domestic/etf/component/list",
            format!("domestic/stock/{code}/total"),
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
    let basket = parse_components(&serde_json::from_slice(&bytes)?, domestic)?;
    Ok((
        basket,
        json!({
            "symbol": fund.symbol, "name": fund.name, "market": fund.market,
            "product_url": format!("https://m.stock.naver.com/{page}"), "holdings_url": url,
        }),
    ))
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
    fetch_listed(fund).await
}

async fn naver_portfolio(fund: &catalog::ListedEtf) -> Result<(Basket, Value)> {
    let symbol = &fund.symbol;
    let code = if fund.market == "NASDAQ" {
        format!("{symbol}.O")
    } else {
        symbol.clone()
    };
    let first = naver_components(fund, &code).await;
    // 비중을 하나도 받지 못한 경우에만 동일한 미국 ETF의 다른 코드로 한 번 더 조회한다.
    let retry = match &first {
        Ok((basket, _)) => !basket.has_weights(),
        Err(error) => !source_unavailable(error),
    };
    if fund.market != "KRX"
        && retry
        && let Ok(search) = stocks::autocomplete(symbol).await
        && let Some(other) = us_etf_code(&search, symbol).filter(|&c| c != code)
        && let Ok(alternate) = naver_components(fund, other).await
    {
        return Ok(alternate);
    }
    first
}

async fn fetch_listed(fund: &catalog::ListedEtf) -> Result<(Basket, Value)> {
    let naver = naver_portfolio(fund).await;
    if roundhill::supports(fund) && !naver.as_ref().is_ok_and(|(basket, _)| basket.has_weights()) {
        // 서로 다른 기준일의 비중이나 종목을 섞지 않는다. 운용사도 실패하면 네이버의 종목명은 보존한다.
        match roundhill::fetch(fund).await {
            Ok(snapshot) => return Ok(snapshot),
            Err(error) if naver.is_err() => {
                return naver.with_context(|| {
                    format!(
                        "네이버 증권과 Roundhill에서 {} 편입 비중을 찾지 못했습니다. {error}",
                        fund.symbol
                    )
                });
            }
            Err(_) => (),
        }
    }
    let (mut basket, metadata) = naver?;
    fill_missing_tickers(&mut basket).await;
    Ok((basket, metadata))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::research::TEST_MARKET;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn listed(symbol: &str, market: &str) -> catalog::ListedEtf {
        catalog::ListedEtf {
            symbol: symbol.into(),
            name: match symbol {
                "HUMN" => "Roundhill Humanoid Robotics ETF".into(),
                "CHAT" => "Roundhill Generative AI & Technology ETF".into(),
                "NCLD" => "Roundhill Neocloud ETF".into(),
                _ => format!("{symbol} ETF"),
            },
            market: market.into(),
            objective: None,
        }
    }

    fn http_error(status: u16) -> anyhow::Error {
        let response = rocket::http::hyper::Response::builder()
            .status(status)
            .body("")
            .unwrap();
        reqwest::Response::from(response)
            .error_for_status()
            .unwrap_err()
            .into()
    }

    #[tokio::test]
    async fn humn_retries_empty_portfolio_and_keeps_the_listed_symbol() {
        let stub = |url: &str| {
            let data = match url {
                "https://m.stock.naver.com/front-api/stock/foreign/etf/portfolio?code=HUMN" => {
                    json!({"result":{"components":{"items":[],"hasNext":false}}})
                }
                "https://m.stock.naver.com/front-api/search/autoComplete?query=HUMN&target=stock" => {
                    json!({"result":{"items":[
                        {"code":"HUMN","nationCode":"USA","stockEndType":"etf","reutersCode":"HUMN.K"}
                    ]}})
                }
                "https://m.stock.naver.com/front-api/stock/foreign/etf/portfolio?code=HUMN.K" => {
                    json!({"result":{"components":{"baseDate":"2026-11-30","items":[
                        {"productType":"domestic","itemName":"Rainbow Robotics","itemCode":"277810",
                         "weight":6.2211,"priceInfo":{"marketType":"KOSDAQ"}}
                    ]}}})
                }
                _ => panic!("예상하지 않은 외부 요청 {url}"),
            };
            Ok(serde_json::to_vec(&data)?)
        };
        let (basket, fund) = TEST_MARKET
            .scope(stub, fetch_listed(&listed("HUMN", "미국")))
            .await
            .unwrap();
        assert_eq!(fund["symbol"], "HUMN");
        assert_eq!(
            fund["product_url"],
            "https://m.stock.naver.com/worldstock/etf/HUMN.K/total"
        );
        assert_eq!(
            fund["holdings_url"],
            "https://m.stock.naver.com/front-api/stock/foreign/etf/portfolio?code=HUMN.K"
        );
        assert_eq!(basket.date.as_deref(), Some("2026-11-30"));
        assert_eq!(basket.stocks[0].weight, Some(6.2211));
        assert_eq!(
            local_symbol(&basket.stocks[0]).as_deref(),
            Some("277810.KQ")
        );
    }

    #[tokio::test]
    async fn humn_uses_roundhill_only_after_both_naver_codes_lack_weights() {
        static STEP: AtomicUsize = AtomicUsize::new(0);
        let stub = |url: &str| {
            let data = match STEP.fetch_add(1, Ordering::Relaxed) {
                0 => {
                    assert!(url.ends_with("portfolio?code=HUMN"));
                    json!({"result":{"components":{"items":[]}}})
                }
                1 => {
                    assert!(url.ends_with("autoComplete?query=HUMN&target=stock"));
                    json!({"result":{"items":[
                        {"code":"HUMN","nationCode":"USA","stockEndType":"etf","reutersCode":"HUMN.K"}
                    ]}})
                }
                2 => {
                    assert!(url.ends_with("portfolio?code=HUMN.K"));
                    json!({"result":{"components":{"baseDate":"2026-11-30","items":[
                        {"itemName":"비중 미제공","weight":null}
                    ]}}})
                }
                3 => {
                    let file_day = url
                        .strip_prefix("https://www.roundhillinvestments.com/assets/data/filepointroundhill.40ru.ru_holdings_")
                        .unwrap().strip_suffix(".csv").unwrap();
                    let day = chrono::NaiveDate::parse_from_str(file_day, "%m%d%Y").unwrap();
                    return Ok(format!(
                        "Date,Account,StockTicker,CUSIP,SecurityName,Weightings,MoneyMarketFlag\n\
                        {0},HUMN,TSLA,ID,Tesla,4.41%,\n\
                        {0},HUMN,BSHRRF3 TRS 022328 GS,TRS,Yushu swap,7.86%,\n\
                        {0},CHAT,NVDA,ID,Other ETF,50%,\n",
                        day.format("%m/%d/%Y")
                    )
                    .into_bytes());
                }
                _ => panic!("예상하지 않은 외부 요청 {url}"),
            };
            Ok(serde_json::to_vec(&data)?)
        };
        let (basket, fund) = TEST_MARKET
            .scope(stub, fetch_listed(&listed("HUMN", "미국")))
            .await
            .unwrap();
        assert_eq!(basket.source, "Roundhill");
        assert_eq!(fund["symbol"], "HUMN");
        assert_eq!(basket.stocks.len(), 2);
        assert_eq!(basket.stocks[0].weight, Some(7.86));
        assert_eq!(local_symbol(&basket.stocks[0]), None);
        assert_eq!(local_symbol(&basket.stocks[1]).as_deref(), Some("TSLA"));
        assert_eq!(basket.stocks[1].weight, Some(4.41));
        assert_eq!(STEP.load(Ordering::Relaxed), 4);
    }

    #[tokio::test]
    async fn stops_calling_each_provider_when_rate_limited_or_unavailable() {
        static STEP: AtomicUsize = AtomicUsize::new(0);
        let stub = |url: &str| match STEP.fetch_add(1, Ordering::Relaxed) {
            0 => {
                assert!(url.ends_with("portfolio?code=HUMN"));
                Err(http_error(429))
            }
            1 => {
                assert!(url.starts_with("https://www.roundhillinvestments.com/assets/data/"));
                Err(http_error(503))
            }
            _ => panic!("장애가 발생한 출처에 재요청했습니다 {url}"),
        };
        let Err(error) = TEST_MARKET
            .scope(stub, fetch_listed(&listed("HUMN", "미국")))
            .await
        else {
            panic!("두 출처 모두 조회할 수 없습니다");
        };
        assert!(error.to_string().contains("네이버 증권과 Roundhill"));
        assert_eq!(STEP.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn keeps_unweighted_naver_rows_if_no_recent_roundhill_file_exists() {
        static FILES: AtomicUsize = AtomicUsize::new(0);
        let stub = |url: &str| {
            if url.ends_with("portfolio?code=NCLD.O") {
                return Ok(serde_json::to_vec(
                    &json!({"result":{"components":{"items":[
                        {"productType":"foreign","itemName":"Tesla","priceInfo":{"symbolCode":"TSLA"}}
                    ]}}}),
                )?);
            }
            if url.ends_with("autoComplete?query=NCLD&target=stock") {
                return Ok(serde_json::to_vec(&json!({"result":{"items":[]}}))?);
            }
            assert!(url.starts_with("https://www.roundhillinvestments.com/assets/data/"));
            FILES.fetch_add(1, Ordering::Relaxed);
            Err(http_error(404))
        };
        let (basket, _) = TEST_MARKET
            .scope(stub, fetch_listed(&listed("NCLD", "NASDAQ")))
            .await
            .unwrap();
        assert_eq!(FILES.load(Ordering::Relaxed), 5);
        assert_eq!(basket.source, "네이버 증권");
        assert_eq!(basket.stocks[0].name, "Tesla");
        assert!(!basket.has_weights());
    }

    #[test]
    fn accepts_only_a_unique_matching_us_etf_code() {
        let item =
            json!({"code":"HUMN","nationCode":"USA","stockEndType":"etf","reutersCode":"HUMN.K"});
        let search = |items: Value| json!({"result":{"items":items}});
        for (key, value) in [
            ("code", "HUM"),
            ("nationCode", "CAN"),
            ("stockEndType", "stock"),
            ("reutersCode", "ARKK.K"),
            ("reutersCode", "HUMN.T"),
            ("reutersCode", "HUMN.K&code=ARKK"),
        ] {
            let mut wrong = item.clone();
            wrong[key] = json!(value);
            assert_eq!(us_etf_code(&search(json!([wrong])), "HUMN"), None);
        }
        let mut other = item.clone();
        other["reutersCode"] = json!("HUMN.O");
        assert_eq!(us_etf_code(&search(json!([item, other])), "HUMN"), None);
    }

    #[tokio::test]
    async fn failed_retry_preserves_published_names_without_inventing_weights() {
        let stub = |url: &str| {
            let data = match url {
                "https://m.stock.naver.com/front-api/stock/foreign/etf/portfolio?code=ARKK" => {
                    json!({"result":{"components":{"items":[
                        {"productType":"foreign","itemName":"Tesla","priceInfo":{"symbolCode":"TSLA"}}
                    ]}}})
                }
                "https://m.stock.naver.com/front-api/search/autoComplete?query=ARKK&target=stock" => {
                    json!({"result":{"items":[
                        {"code":"ARKK","nationCode":"USA","stockEndType":"etf","reutersCode":"ARKK.K"}
                    ]}})
                }
                "https://m.stock.naver.com/front-api/stock/foreign/etf/portfolio?code=ARKK.K" => {
                    anyhow::bail!("재조회 실패")
                }
                _ => panic!("예상하지 않은 외부 요청 {url}"),
            };
            Ok(serde_json::to_vec(&data)?)
        };
        let (basket, fund) = TEST_MARKET
            .scope(stub, fetch_listed(&listed("ARKK", "미국")))
            .await
            .unwrap();
        assert_eq!(basket.stocks[0].name, "Tesla");
        assert_eq!(basket.stocks[0].weight, None);
        assert_eq!(
            fund["product_url"],
            "https://m.stock.naver.com/worldstock/etf/ARKK/total"
        );
    }

    #[tokio::test]
    async fn valid_us_weights_and_empty_domestic_portfolios_skip_code_search() {
        let stub = |url: &str| {
            let data = match url {
                "https://m.stock.naver.com/front-api/stock/foreign/etf/portfolio?code=SPY"
                | "https://m.stock.naver.com/front-api/stock/foreign/etf/portfolio?code=CHAT"
                | "https://m.stock.naver.com/front-api/stock/foreign/etf/portfolio?code=BOTZ.O" => {
                    json!({"result":{"components":{"items":[
                        {"productType":"foreign","itemName":"A","weight":1.5,"priceInfo":{"symbolCode":"A"}},
                        {"productType":"foreign","itemName":"B","priceInfo":{"symbolCode":"B"}}
                    ]}}})
                }
                "https://m.stock.naver.com/front-api/stock/domestic/etf/component/list?code=091160" => {
                    json!({"result":{"items":[]}})
                }
                _ => panic!("예상하지 않은 외부 요청 {url}"),
            };
            Ok(serde_json::to_vec(&data)?)
        };
        for fund in [
            listed("SPY", "미국"),
            listed("CHAT", "미국"),
            listed("BOTZ", "NASDAQ"),
        ] {
            let (basket, _) = TEST_MARKET.scope(stub, fetch_listed(&fund)).await.unwrap();
            assert_eq!(basket.missing_weights, 1);
            assert_eq!(basket.stocks[0].weight, Some(1.5));
        }
        assert!(
            TEST_MARKET
                .scope(stub, fetch_listed(&listed("091160", "KRX")))
                .await
                .is_err()
        );
    }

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
