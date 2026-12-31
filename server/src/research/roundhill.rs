//! 네이버에 편입 비중이 없는 미국 Roundhill ETF의 일별 보유내역을 읽는다.
use super::{Basket, Holding, catalog::ListedEtf, domestic_code, download, source_unavailable};
use anyhow::{Context, Result, ensure};
use chrono::{Datelike, Days, NaiveDate, Utc, Weekday};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) fn supports(fund: &ListedEtf) -> bool {
    matches!(fund.market.as_str(), "미국" | "NASDAQ")
        && fund
            .name
            .split_whitespace()
            .any(|word| word.eq_ignore_ascii_case("Roundhill"))
}

fn holdings_url(symbol: &str, day: NaiveDate) -> String {
    const BASE: &str = "https://www.roundhillinvestments.com/assets/data";
    // RAM은 통합 명세에 없고 별도의 일별 파일을 사용한다.
    if symbol == "RAM" {
        format!(
            "{BASE}/rex_data/rex_ram_holdings_{}.csv",
            day.format("%Y%m%d")
        )
    } else {
        format!(
            "{BASE}/filepointroundhill.40ru.ru_holdings_{}.csv",
            day.format("%m%d%Y")
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Position<'a> {
    date: &'a str,
    account: &'a str,
    stock_ticker: &'a str,
    #[serde(rename = "CUSIP")]
    cusip: &'a str,
    security_name: &'a str,
    weightings: &'a str,
    money_market_flag: &'a str,
}

// CSV의 KS는 코스닥도 포함한다. SS는 스웨덴이어서 중국 상하이(.SS)로 연결하지 않는다.
fn listing(ticker: &str) -> (String, String) {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (code, market) = ticker.split_once(' ').unwrap_or((ticker, "US"));
    let exchange = match market {
        "KS" if domestic_code(code) => "KRX",
        "KQ" if domestic_code(code) => "KOSDAQ",
        "JP" if code.len() == 4 && code.bytes().all(|b| b.is_ascii_alphanumeric()) => "TOKYO",
        "HK" if code.len() <= 5 && digits(code) => "HONG KONG",
        "C1" if code.len() == 6 && digits(code) => "SHANGHAI",
        "C2" if code.len() == 6 && digits(code) => "SHENZHEN",
        "US" => {
            let (base, class) = code.split_once(['/', '.', '-']).unwrap_or((code, ""));
            if (1..=5).contains(&base.len())
                && base.bytes().all(|b| b.is_ascii_uppercase())
                && (base == code || (class.len() == 1 && class.as_bytes()[0].is_ascii_uppercase()))
            {
                return (code.replace('/', "."), "US".into());
            }
            ""
        }
        _ => "",
    };
    // 국채·스왑·옵션 등의 비중은 유지하되 주식 티커를 추정해 연결하지 않는다.
    if exchange.is_empty() {
        (String::new(), String::new())
    } else {
        (code.into(), exchange.into())
    }
}

fn parse(bytes: &[u8], symbol: &str, day: NaiveDate) -> Result<Basket> {
    let mut csv = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(bytes);
    let headers = csv.headers()?.clone();
    let mut stocks = Vec::new();
    let mut missing_weights = 0;
    let mut date = None;
    for record in csv.records() {
        let record = record?;
        let row: Position = record.deserialize(Some(&headers))?;
        if row.account != symbol {
            continue;
        }
        // 통합 파일의 Date는 다음 영업일일 수 있다. 실제 보유 기준일은 파일명에 들어 있다.
        let stamp = NaiveDate::parse_from_str(row.date, "%m/%d/%Y")?;
        ensure!(
            (0..=7).contains(&(stamp - day).num_days()) && date.is_none_or(|d| d == stamp),
            "Roundhill 보유내역의 날짜가 일치하지 않습니다"
        );
        date = Some(stamp);
        if row.money_market_flag.eq_ignore_ascii_case("Y")
            || row.cusip.to_ascii_uppercase().starts_with("CASH")
            || row.stock_ticker.eq_ignore_ascii_case("Cash&Other")
        {
            continue;
        }
        if matches!(row.weightings, "" | "-" | "--" | "N/A") {
            missing_weights += 1;
            continue;
        }
        let weight: f64 = row
            .weightings
            .strip_suffix('%')
            .context("Roundhill 비중 단위 누락")?
            .trim()
            .parse()?;
        ensure!(
            weight.is_finite() && !row.security_name.is_empty(),
            "Roundhill 구성종목 형식 오류"
        );
        let (ticker, exchange) = listing(row.stock_ticker);
        stocks.push(Holding {
            name: row.security_name.into(),
            symbol: ticker,
            exchange,
            weight: Some(weight),
        });
    }
    ensure!(
        !stocks.is_empty(),
        "Roundhill 명세에 {symbol} 편입 비중이 없습니다"
    );
    // 원본은 티커 순서다. 네이버와 같은 상위 10개 기준으로 ETF 전체 대비 공시 비중을 유지한다.
    stocks.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    stocks.truncate(10);
    Ok(Basket {
        source: "Roundhill",
        date: Some(day.to_string()),
        stocks,
        other_weight: None,
        missing_weights,
    })
}

async fn latest(fund: &ListedEtf, today: NaiveDate) -> Result<(Basket, Value)> {
    for offset in 0..7 {
        let day = today - Days::new(offset);
        if matches!(day.weekday(), Weekday::Sat | Weekday::Sun) {
            continue;
        }
        let url = holdings_url(&fund.symbol, day);
        let bytes = match download(&url).await {
            Ok(bytes) => bytes,
            Err(error) if source_unavailable(&error) => {
                return Err(error).context("Roundhill 보유내역을 불러오지 못했습니다");
            }
            Err(_) => continue,
        };
        // 미게시 날짜에는 404 대신 안내 페이지를 돌려주기도 한다.
        let Ok(basket) = parse(&bytes, &fund.symbol, day) else {
            continue;
        };
        let product = format!(
            "https://www.roundhillinvestments.com/etf/{}/",
            fund.symbol.to_ascii_lowercase()
        );
        return Ok((
            basket,
            json!({
                "symbol": fund.symbol, "name": fund.name, "market": fund.market,
                "product_url": product, "holdings_url": url,
            }),
        ));
    }
    anyhow::bail!("최근 7일간 유효한 Roundhill 보유내역이 없습니다")
}

pub(super) async fn fetch(fund: &ListedEtf) -> Result<(Basket, Value)> {
    tokio::time::timeout(
        Duration::from_secs(8),
        latest(fund, Utc::now().date_naive()),
    )
    .await
    .context("Roundhill 보유내역 조회 시간 초과")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::research::{TEST_MARKET, local_symbol};

    const HEADER: &str =
        "Date,Account,StockTicker,CUSIP,SecurityName,Weightings,MoneyMarketFlag\r\n";

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 24).unwrap()
    }

    #[test]
    fn separates_funds_and_ranks_disclosed_percentages_after_excluding_cash() {
        let mut csv = format!(
            "\u{feff}{HEADER}\
            12/28/2026,CHAT,AAA,OTHER,Other fund,88%,\r\n\
            12/28/2026,HUMN,TWD,CASHTWD,Currency,16%,\r\n\
            12/28/2026,HUMN,FGXXX,MMF,Money market,15%,Y\r\n\
            12/28/2026,HUMN,Cash&Other,Cash&Other,Cash,14%,\r\n\
            12/28/2026,HUMN,XYZ,XYZ,Missing,--,\r\n"
        );
        for i in 1..=11 {
            csv.push_str(&format!(
                "12/28/2026,HUMN,{i:04} JP,ID{i},Company {i},{i}%,\r\n"
            ));
        }
        csv.push_str("12/28/2026,HUMN,TSLA,ID,\"Tesla, Inc.\",12.34%,\r\n");
        let basket = parse(csv.as_bytes(), "HUMN", day()).unwrap();
        assert_eq!(basket.source, "Roundhill");
        assert_eq!(basket.date.as_deref(), Some("2026-12-24"));
        assert_eq!(basket.other_weight, None);
        assert_eq!(basket.missing_weights, 1);
        assert_eq!(basket.stocks.len(), 10);
        assert_eq!(basket.stocks[0].name, "Tesla, Inc.");
        assert_eq!(basket.stocks[0].weight, Some(12.34));
        assert_eq!(basket.stocks[9].weight, Some(3.0));
        assert_eq!(local_symbol(&basket.stocks[9]).as_deref(), Some("0003.T"));
    }

    #[test]
    fn recognizes_only_supported_equity_tickers() {
        for (ticker, expected) in [
            ("TSLA", Some("TSLA")),
            ("BF/B", Some("BF.B")),
            ("277810 KS", Some("277810")),
            ("6324 JP", Some("6324.T")),
            ("9880 HK", Some("9880.HK")),
            ("688017 C1", Some("688017.SS")),
            ("002472 C2", Some("002472.SZ")),
            ("HEXAB SS", None),
            ("ABC GR", None),
            ("912797WD5", None),
            ("BSHRRF3 TRS 022328 GS", None),
            ("4SPY  270312C00033670", None),
            ("AAPL&code=TSLA", None),
            ("", None),
        ] {
            let (symbol, exchange) = listing(ticker);
            let row = Holding {
                name: String::new(),
                symbol,
                exchange,
                weight: None,
            };
            assert_eq!(local_symbol(&row).as_deref(), expected, "{ticker}");
        }
    }

    #[test]
    fn rejects_empty_mixed_or_invalid_disclosures() {
        for body in [
            "",
            "12/28/2026,OTHER,AAA,ID,Wrong fund,100%,",
            "12/28/2026,HUMN,TSLA,ID,Tesla,,",
            "12/28/2026,HUMN,TSLA,ID,Tesla,NaN%,",
            "12/28/2026,HUMN,TSLA,ID,Tesla,0.123,",
            "12/28/2026,HUMN,TSLA,ID,Tesla,7%,\n12/29/2026,HUMN,AAA,ID,Other,8%,",
            "12/10/2026,HUMN,TSLA,ID,Tesla,7%,",
        ] {
            assert!(
                parse(format!("{HEADER}{body}").as_bytes(), "HUMN", day()).is_err(),
                "{body}"
            );
        }
    }

    #[tokio::test]
    async fn finds_previous_file_over_a_holiday_weekend() {
        let fund = ListedEtf {
            symbol: "HUMN".into(),
            name: "Roundhill Humanoid Robotics ETF".into(),
            market: "미국".into(),
            objective: None,
        };
        let stub = |url: &str| match url {
            "https://www.roundhillinvestments.com/assets/data/filepointroundhill.40ru.ru_holdings_12282026.csv" => {
                Ok(b"<html>Object Moved</html>".to_vec())
            }
            "https://www.roundhillinvestments.com/assets/data/filepointroundhill.40ru.ru_holdings_12252026.csv" =>
            {
                anyhow::bail!("휴장일")
            }
            "https://www.roundhillinvestments.com/assets/data/filepointroundhill.40ru.ru_holdings_12242026.csv" => {
                Ok(
                    format!("{HEADER}12/28/2026,HUMN,277810 KS,ID,Rainbow Robotics,5.08%,")
                        .into_bytes(),
                )
            }
            _ => panic!("예상하지 않은 외부 요청 {url}"),
        };
        let (basket, metadata) = TEST_MARKET
            .scope(stub, latest(&fund, day() + Days::new(4)))
            .await
            .unwrap();
        assert_eq!(basket.date.as_deref(), Some("2026-12-24"));
        assert_eq!(
            metadata["product_url"],
            "https://www.roundhillinvestments.com/etf/humn/"
        );
        assert_eq!(metadata["holdings_url"], holdings_url("HUMN", day()));
        assert_eq!(metadata["symbol"], "HUMN");
        assert_eq!(
            holdings_url("RAM", day()),
            "https://www.roundhillinvestments.com/assets/data/rex_data/rex_ram_holdings_20261224.csv"
        );
    }
}
