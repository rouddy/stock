//! 네이버 증권의 종목명·코드 검색과 개별 종목 조회.
use super::{canonical_symbol, domestic_code, download, listed_symbol};
use anyhow::{Context, Result};
use reqwest::{StatusCode, Url};
use serde_json::Value;
use std::collections::BTreeSet;

pub struct Listing {
    pub name: String,
    pub symbol: String,
    pub code: String,
    pub market: String,
}

pub(super) async fn autocomplete(query: &str) -> Result<Value> {
    let mut url = Url::parse("https://m.stock.naver.com/front-api/search/autoComplete")?;
    url.query_pairs_mut().append_pair("query", query).append_pair("target", "stock");
    Ok(serde_json::from_slice(&download(url.as_str()).await?)?)
}

fn valid_code(code: &str) -> bool {
    code.len() <= 24
        && code.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

pub(super) async fn quote(code: &str) -> Result<Option<Value>> {
    if !valid_code(code) {
        return Ok(None);
    }
    let host = if domestic_code(code) {
        "https://m.stock.naver.com/api"
    } else {
        "https://api.stock.naver.com"
    };
    match download(&format!("{host}/stock/{code}/basic")).await {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.downcast_ref::<reqwest::Error>().and_then(reqwest::Error::status)
            .is_some_and(|status| matches!(status, StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::CONFLICT)) => Ok(None),
        Err(error) => Err(error),
    }
}

fn listing(item: &Value, name: &str, symbol: &str, exchange: &str, market: &str) -> Option<Listing> {
    let code = item["reutersCode"].as_str()?;
    let name = name.trim();
    if name.is_empty() || !valid_code(code) || !matches!(item["stockEndType"].as_str(), Some("stock" | "etf")) {
        return None;
    }
    let symbol = canonical_symbol(&listed_symbol(&symbol.trim().to_ascii_uppercase(), exchange)?);
    Some(Listing { name: name.into(), symbol, code: code.into(), market: market.into() })
}

fn listing_from_quote(item: &Value, code: &str) -> Option<Listing> {
    if !item["reutersCode"].as_str()?.eq_ignore_ascii_case(code)
        || item["tradeStopType"]["name"].as_str() != Some("TRADING")
    {
        return None;
    }
    let exchange = item["stockExchangeName"].as_str()?;
    let symbol = item["symbolCode"].as_str().or_else(|| item["itemCode"].as_str())?;
    let market = item["stockExchangeType"]["nameKor"].as_str().unwrap_or(exchange);
    let name = item["stockName"].as_str().filter(|name| !name.trim().is_empty())
        .or_else(|| item["stockNameEng"].as_str())?;
    listing(item, name, symbol, exchange, market)
}

pub async fn lookup(code: &str) -> Result<Option<Listing>> {
    Ok(quote(code).await?.as_ref().and_then(|item| listing_from_quote(item, code)))
}

pub async fn search(query: &str) -> Result<Vec<Listing>> {
    let data = autocomplete(query).await?;
    let mut seen = BTreeSet::new();
    let mut results: Vec<_> = data["result"]["items"].as_array().context("종목 검색 응답 형식 오류")?
        .iter().filter_map(|item| {
            let exchange = item["typeCode"].as_str()?;
            let market = item["typeName"].as_str().unwrap_or(exchange);
            listing(item, item["name"].as_str()?, item["code"].as_str()?, exchange, market)
        })
        .filter(|item| seen.insert(item.code.clone()))
        .take(20).collect();
    if results.is_empty() && query.contains('.') && valid_code(query) {
        // 자동완성에 나오지 않는 거래소 접미사 포함 코드도 개별 시세에서 찾는다.
        let key = canonical_symbol(query);
        let code = if domestic_code(&key) { key } else { query.to_ascii_uppercase() };
        results.extend(lookup(&code).await?);
    }
    Ok(results)
}
