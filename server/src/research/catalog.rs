//! 국내·미국 상장 ETF 명부를 읽어 티커·이름을 검색한다. 검색어는 외부로 전송하지 않는다.
use super::{FUNDS, download, is_etf_code};
use anyhow::{Context, Result, ensure};
use async_graphql::SimpleObject;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const NASDAQ: &str = "https://www.nasdaqtrader.com/dynamic/SymDir/nasdaqlisted.txt";
const OTHER_US: &str = "https://www.nasdaqtrader.com/dynamic/SymDir/otherlisted.txt";
const KRX: &str = "https://finance.naver.com/api/sise/etfItemList.nhn";

#[derive(Clone, Serialize, SimpleObject)]
pub struct ListedEtf {
    pub symbol: String,
    pub name: String,
    pub market: String,
    pub objective: Option<String>,
}

impl ListedEtf {
    fn new(symbol: &str, name: &str, market: &str) -> Self {
        Self {
            symbol: symbol.into(),
            name: name.trim().into(),
            market: market.into(),
            objective: None,
        }
    }
}

#[derive(Serialize, SimpleObject)]
pub struct EtfSearch {
    pub benchmarks: Vec<ListedEtf>,
    /// 명부 갱신에 실패한 시장
    pub unavailable: Vec<String>,
}

fn us_list(bytes: &[u8], market: &str) -> Result<Vec<ListedEtf>> {
    let mut csv = csv::ReaderBuilder::new()
        .delimiter(b'|')
        .flexible(true)
        .trim(csv::Trim::All)
        .from_reader(bytes);
    let headers = csv.headers()?;
    let columns = headers.len();
    let column = |name| {
        headers
            .iter()
            .position(|s| s == name)
            .context("미국 종목 명부의 열이 누락되었습니다")
    };
    let (name, test, etf) = (
        column("Security Name")?,
        column("Test Issue")?,
        column("ETF")?,
    );
    let mut output = Vec::new();
    for row in csv.records() {
        let row = row?;
        // otherlisted.txt의 마지막 생성 시각 행은 본문보다 열이 하나 적다.
        if row
            .get(0)
            .is_some_and(|s| s.starts_with("File Creation Time:"))
        {
            break;
        }
        ensure!(row.len() == columns, "미국 종목 명부의 열 수가 다릅니다");
        if &row[test] == "N" && &row[etf] == "Y" && is_etf_code(&row[0]) && !row[name].is_empty() {
            output.push(ListedEtf::new(&row[0], &row[name], market));
        }
    }
    ensure!(!output.is_empty(), "미국 ETF 명부가 비어 있습니다");
    Ok(output)
}

fn kr_list(bytes: &[u8]) -> Result<Vec<ListedEtf>> {
    #[derive(Deserialize)]
    struct Item {
        itemcode: String,
        itemname: String,
    }
    #[derive(Deserialize)]
    struct List {
        #[serde(rename = "etfItemList")]
        items: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Response {
        result: List,
    }
    let (body, _, errors) = encoding_rs::EUC_KR.decode(bytes);
    ensure!(!errors, "국내 종목 명부의 문자 인코딩 오류");
    let list: Response = serde_json::from_str(&body)?;
    let output: Vec<_> = list
        .result
        .items
        .into_iter()
        .filter(|item| is_etf_code(&item.itemcode) && !item.itemname.trim().is_empty())
        .map(|item| ListedEtf::new(&item.itemcode, &item.itemname, "KRX"))
        .collect();
    ensure!(!output.is_empty(), "국내 ETF 명부가 비어 있습니다");
    Ok(output)
}

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) by_symbol: BTreeMap<String, ListedEtf>,
    pub(super) unavailable: Vec<String>,
}

impl Catalog {
    fn listings(&self, symbols: Vec<String>) -> Vec<ListedEtf> {
        let mut seen = BTreeSet::new();
        symbols
            .iter()
            .filter_map(|symbol| self.by_symbol.get(&symbol.trim().to_ascii_uppercase()))
            .filter(|etf| seen.insert(&etf.symbol))
            .cloned()
            .collect()
    }

    fn extend(&mut self, market: &str, result: Result<Vec<ListedEtf>>) {
        match result {
            Ok(rows) => self
                .by_symbol
                .extend(rows.into_iter().map(|row| (row.symbol.clone(), row))),
            Err(_) => self.unavailable.push(market.into()),
        }
    }

    fn add_defaults(&mut self) {
        for fund in FUNDS {
            let row = self
                .by_symbol
                .entry(fund.symbol.into())
                .or_insert_with(|| ListedEtf::new(fund.symbol, fund.name, "미국"));
            row.objective = Some(fund.objective.into());
        }
    }

    fn search(&self, query: &str) -> EtfSearch {
        let query = query.trim().to_uppercase();
        let words: Vec<_> = query.split_whitespace().collect();
        let mut matches: Vec<_> = self
            .by_symbol
            .values()
            .filter_map(|etf| {
                let name = etf.name.to_uppercase();
                let objective = etf.objective.as_deref().unwrap_or("").to_uppercase();
                let priority = if etf.symbol == query {
                    0
                } else if name == query {
                    1
                } else if etf.symbol.starts_with(&query) {
                    2
                } else if name.split_whitespace().any(|word| word == query) {
                    3
                } else if name.contains(&query) || objective.contains(&query) {
                    4
                } else {
                    let text = format!("{} {name} {objective}", etf.symbol);
                    if !words.iter().all(|word| text.contains(word)) {
                        return None;
                    }
                    5
                };
                Some((priority, etf))
            })
            .collect();
        matches.sort_by_key(|(priority, etf)| {
            (
                *priority,
                etf.objective.is_none(),
                etf.name.len(),
                &etf.symbol,
            )
        });
        EtfSearch {
            benchmarks: matches
                .into_iter()
                .take(30)
                .map(|(_, etf)| etf.clone())
                .collect(),
            unavailable: self.unavailable.clone(),
        }
    }
}

// 명부를 공유하되 포트폴리오 정보는 캐시하지 않는다. 갱신 중의 중복 다운로드도 방지한다.
pub(super) async fn catalog() -> Arc<Catalog> {
    static CACHE: Mutex<Option<(Instant, Arc<Catalog>)>> = Mutex::const_new(None);
    let mut cache = CACHE.lock().await;
    if let Some((until, catalog)) = cache.as_ref()
        && *until > Instant::now()
    {
        return catalog.clone();
    }
    let (nasdaq, other, krx) = tokio::join!(download(NASDAQ), download(OTHER_US), download(KRX));
    let mut catalog = Catalog::default();
    catalog.extend("NASDAQ", nasdaq.and_then(|v| us_list(&v, "NASDAQ")));
    catalog.extend("미국 기타 거래소", other.and_then(|v| us_list(&v, "미국")));
    catalog.extend("KRX", krx.and_then(|v| kr_list(&v)));
    catalog.add_defaults();
    let ttl = if catalog.unavailable.is_empty() {
        6 * 3600
    } else {
        60
    };
    let catalog = Arc::new(catalog);
    *cache = Some((Instant::now() + Duration::from_secs(ttl), catalog.clone()));
    catalog
}

pub async fn search(query: &str) -> Result<EtfSearch> {
    ensure!(
        !query.trim().is_empty() && query.chars().count() <= 100,
        "ETF 검색어를 1~100자로 입력하세요"
    );
    Ok(catalog().await.search(query))
}

pub async fn listings(symbols: Vec<String>) -> Vec<ListedEtf> {
    if symbols.is_empty() {
        return Vec::new();
    }
    catalog().await.listings(symbols)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_names_and_whole_terms_survive_the_result_limit() {
        let mut catalog = Catalog::default();
        for i in 0..40 {
            let code = format!("{i:06}");
            catalog.by_symbol.insert(
                code.clone(),
                ListedEtf::new(&code, "KODEX 미국AI반도체TOP10", "KRX"),
            );
        }
        catalog.by_symbol.insert(
            "091160".into(),
            ListedEtf::new("091160", "KODEX 반도체", "KRX"),
        );
        let matches = catalog.search("반도체").benchmarks;
        assert_eq!(matches.len(), 30);
        assert_eq!(matches[0].symbol, "091160");
        assert_eq!(
            catalog.search("kodex 반도체").benchmarks[0].symbol,
            "091160"
        );
    }

    #[test]
    fn searches_listed_etfs_only_with_exact_tickers_first() {
        let mut catalog = Catalog::default();
        let nasdaq = b"Symbol|Security Name|Test Issue|ETF\nTEST|Test ETF|Y|Y\nAA|Company|N|N\nQQQM|Nasdaq 100 ETF|N|Y\nQQQ|Index Trust|N|Y\n";
        catalog.extend("NASDAQ", us_list(nasdaq, "NASDAQ"));
        let other = b"ACT Symbol|Security Name|ETF|Test Issue\nSPY|S&P 500 ETF|Y|N\nFile Creation Time: 1222202603:01||\n";
        catalog.extend("미국", us_list(other, "미국"));
        let krx = r#"{"result":{"etfItemList":[{"itemcode":"0123A0","itemname":"국내 반도체"}]}}"#;
        catalog.extend("KRX", kr_list(&encoding_rs::EUC_KR.encode(krx).0));
        catalog.add_defaults();
        assert_eq!(catalog.by_symbol.len(), 7);
        assert_eq!(catalog.search(" qqq ").benchmarks[0].symbol, "QQQ");
        assert_eq!(catalog.search("100 nasdaq").benchmarks[0].symbol, "QQQM");
        assert_eq!(catalog.search("S&P").benchmarks.len(), 2);
        assert_eq!(catalog.search("반도체").benchmarks.len(), 2);
        let names = catalog.listings(vec![
            "0123a0".into(),
            "미등록".into(),
            "QQQ".into(),
            "qqq".into(),
        ]);
        assert_eq!(names.len(), 2);
        assert_eq!(names[0].name, "국내 반도체");
        assert_eq!(names[1].symbol, "QQQ");
        assert!(catalog.search("company").benchmarks.is_empty());
        assert!(catalog.search("test").benchmarks.is_empty());
        assert!(us_list(b"bad response", "미국").is_err());
        assert!(kr_list(b"{}").is_err());
    }
}
