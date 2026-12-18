//! 한국투자증권 실전계좌용 읽기 전용 REST API.
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::StatusCode;
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::{Fields, market::number, worker};
use crate::{
    family::Store,
    kb::{http_client, limited_body},
};

pub(super) const PROVIDER: &str = "kis";
const BASE: &str = "https://openapi.koreainvestment.com:9443";
const DOMESTIC: &str = "/uapi/domestic-stock/v1/trading/inquire-balance";
const OVERSEAS: &str = "/uapi/overseas-stock/v1/trading/inquire-present-balance";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Account {
    number: String,
    product: String,
}

impl Account {
    pub(super) fn from_fields(fields: &Fields) -> Result<Self> {
        let account = Self {
            number: fields.get("account_number").cloned().unwrap_or_default(),
            product: fields.get("product_code").cloned().unwrap_or_default(),
        };
        account.validate()?;
        Ok(account)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.number.len() == 8
                && self.number.bytes().all(|c| c.is_ascii_digit())
                && self.product.len() == 2
                && self.product.bytes().all(|c| c.is_ascii_digit()),
            "한국투자증권 계좌번호 앞 8자리와 상품코드 2자리를 입력하세요"
        );
        Ok(())
    }

    pub(super) fn full_number(&self) -> String {
        format!("{}{}", self.number, self.product)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Inquiry {
    Verify { account: Option<Account> },
    Balances { account: Account },
    Quote { exchange: String, symbol: String },
}

#[derive(Deserialize, Serialize)]
pub(super) struct Balances {
    pub domestic: Option<Vec<Value>>,
    pub overseas: Option<Vec<Value>>,
}

struct Session {
    token: String,
    expires: Instant,
}

pub(crate) struct Api {
    client: reqwest::Client,
    base: String,
    sessions: Mutex<HashMap<[u8; 32], Session>>,
}

impl Api {
    pub(crate) fn new() -> Self {
        Self {
            client: http_client(),
            base: BASE.into(),
            sessions: Mutex::default(),
        }
    }

    async fn token(&self, keys: &Fields, rejected: Option<&str>) -> Result<String> {
        let app_key = keys
            .get("app_key")
            .context("한국투자증권 App Key가 없습니다")?;
        let secret = keys
            .get("app_secret")
            .context("한국투자증권 App Secret이 없습니다")?;
        let binding = digest(&SHA256, &serde_json::to_vec(&(app_key, secret))?);
        let binding: [u8; 32] = binding.as_ref().try_into().expect("SHA-256 출력 길이");
        let mut sessions = self.sessions.lock().await;
        sessions.retain(|_, session| session.expires > Instant::now());
        if let Some(session) = sessions.get(&binding)
            && rejected != Some(session.token.as_str())
        {
            return Ok(session.token.clone());
        }
        let body = super::market::response(self.client.post(format!("{}/oauth2/tokenP", self.base))
            .json(&json!({"grant_type":"client_credentials", "appkey":app_key, "appsecret":secret})))
            .await?;
        let token = body["access_token"]
            .as_str()
            .filter(|token| !token.is_empty())
            .context("한국투자증권 토큰을 발급받을 수 없습니다")?
            .to_owned();
        let lifetime = body["expires_in"]
            .as_u64()
            .or_else(|| body["expires_in"].as_str()?.parse().ok())
            .filter(|seconds| *seconds > 0)
            .context("한국투자증권 토큰 유효기간이 없습니다")?;
        let expires = Instant::now() + Duration::from_secs(lifetime.min(86400).saturating_sub(60));
        sessions.insert(
            binding,
            Session {
                token: token.clone(),
                expires,
            },
        );
        Ok(token)
    }

    async fn get(
        &self,
        keys: &Fields,
        path: &str,
        tr: &str,
        continuation: &str,
        query: &[(&str, &str)],
    ) -> Result<(Value, bool)> {
        let query_upstream = |token: &str| {
            self.client
                .get(format!("{}{path}", self.base))
                .header("appkey", &keys["app_key"])
                .header("appsecret", &keys["app_secret"])
                .header("tr_id", tr)
                .header("tr_cont", continuation)
                .header("custtype", "P")
                .bearer_auth(token)
                .query(query)
                .send()
        };
        let mut rejected = None::<String>;
        loop {
            let token = self.token(keys, rejected.as_deref()).await?;
            let response = query_upstream(&token)
                .await
                .map_err(reqwest::Error::without_url)?;
            if rejected.is_none() && response.status() == StatusCode::UNAUTHORIZED {
                rejected = Some(token);
                continue;
            }
            let more = matches!(
                response
                    .headers()
                    .get("tr_cont")
                    .and_then(|value| value.to_str().ok()),
                Some("M" | "F")
            );
            let body = limited_body(response, 4 * 1024 * 1024)
                .await
                .map_err(|error| match error.downcast::<reqwest::Error>() {
                    Ok(error) => error.without_url().into(),
                    Err(error) => error,
                })?;
            let data: Value = serde_json::from_slice(&body)?;
            if rejected.is_none() && data["msg_cd"] == "EGW00123" {
                rejected = Some(token);
                continue;
            }
            ensure!(
                number(&data["rt_cd"]) == Some(0.0),
                super::ApiErrorKind::UpstreamRejected
            );
            return Ok((data, more));
        }
    }

    async fn balance_page(
        &self,
        keys: &Fields,
        account: &Account,
        overseas: bool,
        continuation: &str,
        cursor: (&str, &str),
    ) -> Result<(Value, bool)> {
        let mut query = vec![
            ("CANO", account.number.as_str()),
            ("ACNT_PRDT_CD", account.product.as_str()),
        ];
        let (path, tr) = if overseas {
            // 외화 기준, 전체 국가 및 시장, 일반해외주식과 미니스탁.
            query.extend([
                ("WCRC_FRCR_DVSN_CD", "02"),
                ("NATN_CD", "000"),
                ("TR_MKET_CD", "00"),
                ("INQR_DVSN_CD", "00"),
            ]);
            (OVERSEAS, "CTRP6504R")
        } else {
            query.extend([
                ("AFHR_FLPR_YN", "N"),
                ("OFL_YN", ""),
                ("INQR_DVSN", "02"),
                ("UNPR_DVSN", "01"),
                ("FUND_STTL_ICLD_YN", "N"),
                ("FNCG_AMT_AUTO_RDPT_YN", "N"),
                ("PRCS_DVSN", "00"),
                ("CTX_AREA_FK100", cursor.0),
                ("CTX_AREA_NK100", cursor.1),
            ]);
            (DOMESTIC, "TTTC8434R")
        };
        self.get(keys, path, tr, continuation, &query).await
    }

    async fn balance(
        &self,
        keys: &Fields,
        account: &Account,
        overseas: bool,
    ) -> Result<Vec<Value>> {
        let mut output = Vec::new();
        let mut continuation = "";
        let mut cursor = (String::new(), String::new());
        let mut seen = HashSet::new();
        for _ in 0..100 {
            let (mut body, more) = self
                .balance_page(
                    keys,
                    account,
                    overseas,
                    continuation,
                    (&cursor.0, &cursor.1),
                )
                .await?;
            let page = match body["output1"].take() {
                Value::Array(rows) => rows,
                row @ Value::Object(_) if overseas => vec![row],
                _ => bail!("한국투자증권 보유종목 목록이 없습니다"),
            };
            // 해외 체결기준 잔고 응답에는 별도의 페이지 키가 없다.
            cursor = if overseas {
                (String::new(), String::new())
            } else {
                (
                    body["ctx_area_fk100"].as_str().unwrap_or("").to_owned(),
                    body["ctx_area_nk100"].as_str().unwrap_or("").to_owned(),
                )
            };
            if more {
                let page_id = if overseas {
                    digest(&SHA256, &serde_json::to_vec(&page)?)
                        .as_ref()
                        .to_vec()
                } else {
                    ensure!(
                        !cursor.0.trim().is_empty() || !cursor.1.trim().is_empty(),
                        "한국투자증권 국내 잔고 다음 페이지 키가 없습니다"
                    );
                    serde_json::to_vec(&cursor)?
                };
                ensure!(
                    !page.is_empty() && seen.insert(page_id),
                    "한국투자증권 잔고 페이지가 반복되거나 비어 있습니다"
                );
            }
            output.extend(page);
            if !more {
                return Ok(output);
            }
            continuation = "N";
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        bail!("한국투자증권 잔고 마지막 페이지를 확인할 수 없습니다")
    }

    pub(super) async fn lookup(&self, keys: &Fields, inquiry: Inquiry) -> Result<Value> {
        match inquiry {
            Inquiry::Verify { account } => {
                if let Some(account) = account {
                    account.validate()?;
                    let (body, _) = self
                        .balance_page(keys, &account, false, "", ("", ""))
                        .await?;
                    ensure!(
                        body["output1"].is_array(),
                        "한국투자증권 국내 잔고 목록이 없습니다"
                    );
                } else {
                    self.token(keys, None).await?;
                }
                Ok(Value::Null)
            }
            Inquiry::Balances { account } => {
                account.validate()?;
                self.token(keys, None).await?;
                let domestic = self.balance(keys, &account, false).await.ok();
                let overseas = self.balance(keys, &account, true).await.ok();
                Ok(serde_json::to_value(Balances { domestic, overseas })?)
            }
            Inquiry::Quote { exchange, symbol } => {
                ensure!(
                    !symbol.is_empty()
                        && symbol.len() <= 24
                        && symbol
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)),
                    "한국투자증권 종목코드를 확인하세요"
                );
                let price = if exchange == "KRX" {
                    let (body, _) = self
                        .get(
                            keys,
                            "/uapi/domestic-stock/v1/quotations/inquire-price",
                            "FHKST01010100",
                            "",
                            &[("FID_COND_MRKT_DIV_CODE", "J"), ("FID_INPUT_ISCD", &symbol)],
                        )
                        .await?;
                    number(&body["output"]["stck_prpr"])
                } else {
                    let code = if exchange == "AMX" { "AMS" } else { &exchange };
                    ensure!(
                        [
                            "NAS", "NYS", "AMS", "HKS", "SHS", "SZS", "TSE", "HSX", "HNX"
                        ]
                        .contains(&code),
                        "한국투자증권 거래소를 확인하세요"
                    );
                    let (body, _) = self
                        .get(
                            keys,
                            "/uapi/overseas-price/v1/quotations/price",
                            "HHDFS00000300",
                            "",
                            &[("AUTH", ""), ("EXCD", code), ("SYMB", &symbol)],
                        )
                        .await?;
                    number(&body["output"]["last"])
                };
                Ok(json!(
                    price
                        .filter(|price| *price > 0.0)
                        .context("한국투자증권 현재가가 없습니다")?
                ))
            }
        }
    }
}

pub(super) async fn query(store: &Store, fields: &Fields, inquiry: Inquiry) -> Result<Value> {
    let keys = ["app_key", "app_secret"]
        .into_iter()
        .map(|name| {
            Ok((
                name.to_owned(),
                fields
                    .get(name)
                    .cloned()
                    .context("한국투자증권 App Key와 App Secret을 등록하세요")?,
            ))
        })
        .collect::<Result<Fields>>()?;
    if crate::envelope::enabled() {
        worker::api(
            store.db.id,
            PROVIDER,
            &keys,
            "kis",
            serde_json::to_value(inquiry)?,
        )
        .await
    } else {
        store.kis.lookup(&keys, inquiry).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::Url;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn official_read_requests_reuse_a_token_and_follow_domestic_pages() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let api = Api { base, ..Api::new() };
        let mock = tokio::spawn(async move {
            for call in 0..7 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                stream.read_line(&mut request).await.unwrap();
                let mut headers = Fields::new();
                loop {
                    let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    let (key, value) = line.split_once(':').unwrap();
                    headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
                }
                let mut request_body = vec![
                    0;
                    headers
                        .get("content-length")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or_default()
                ];
                stream.read_exact(&mut request_body).await.unwrap();
                let (method, remaining) = request.split_once(' ').unwrap();
                let (path, _) = remaining.split_once(' ').unwrap();
                let url = Url::parse(&format!("http://localhost{path}")).unwrap();
                let query: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
                if !matches!(call, 0 | 5) {
                    assert_eq!(method, "GET");
                    let expected_token = if call == 6 {
                        "Bearer renewed-token"
                    } else {
                        "Bearer fixture-token"
                    };
                    assert_eq!(headers["authorization"], expected_token);
                    assert_eq!(headers["appkey"], "fixture-key");
                }
                let (continuation, response) = match call {
                    0 | 5 => {
                        assert_eq!(method, "POST");
                        assert_eq!(url.path(), "/oauth2/tokenP");
                        assert_eq!(
                            serde_json::from_slice::<Value>(&request_body).unwrap(),
                            json!({"grant_type":"client_credentials","appkey":"fixture-key","appsecret":"fixture-secret"})
                        );
                        let issued = if call == 5 {
                            "renewed-token"
                        } else {
                            "fixture-token"
                        };
                        ("", json!({"access_token":issued,"expires_in":86400}))
                    }
                    1 | 2 => {
                        assert_eq!(url.path(), DOMESTIC);
                        assert_eq!(headers["tr_id"], "TTTC8434R");
                        assert_eq!(query["CANO"], "12345678");
                        assert_eq!(query["ACNT_PRDT_CD"], "01");
                        assert_eq!(query["INQR_DVSN"], "02");
                        if call == 1 {
                            assert_eq!(headers["tr_cont"], "");
                            assert_eq!(query["CTX_AREA_FK100"], "");
                            (
                                "M",
                                json!({"rt_cd":"0","ctx_area_fk100":"first-page","ctx_area_nk100":"next","output1":[{"pdno":"005930"}]}),
                            )
                        } else {
                            assert_eq!(headers["tr_cont"], "N");
                            assert_eq!(query["CTX_AREA_FK100"], "first-page");
                            assert_eq!(query["CTX_AREA_NK100"], "next");
                            ("D", json!({"rt_cd":"0","output1":[{"pdno":"000660"}]}))
                        }
                    }
                    3 => {
                        assert_eq!(url.path(), OVERSEAS);
                        assert_eq!(headers["tr_id"], "CTRP6504R");
                        assert_eq!(query["NATN_CD"], "000");
                        assert_eq!(query["WCRC_FRCR_DVSN_CD"], "02");
                        ("", json!({"rt_cd":"0","output1":[{"pdno":"AAPL"}]}))
                    }
                    _ => {
                        assert_eq!(url.path(), "/uapi/overseas-price/v1/quotations/price");
                        assert_eq!(headers["tr_id"], "HHDFS00000300");
                        assert_eq!(query["EXCD"], "AMS");
                        assert_eq!(query["SYMB"], "SPY");
                        if call == 4 {
                            ("", json!({"rt_cd":"1","msg_cd":"EGW00123"}))
                        } else {
                            ("", json!({"rt_cd":"0","output":{"last":"583.00"}}))
                        }
                    }
                };
                let response = response.to_string();
                stream.write_all(format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\ntr_cont: {continuation}\r\nContent-Length: {}\r\n\r\n{response}",
                    response.len()
                ).as_bytes()).await.unwrap();
            }
        });
        let keys = Fields::from([
            ("app_key".into(), "fixture-key".into()),
            ("app_secret".into(), "fixture-secret".into()),
        ]);
        let account = Account {
            number: "12345678".into(),
            product: "01".into(),
        };
        let balances: Balances = serde_json::from_value(
            api.lookup(&keys, Inquiry::Balances { account })
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            balances.domestic.unwrap(),
            [json!({"pdno":"005930"}), json!({"pdno":"000660"})]
        );
        assert_eq!(balances.overseas.unwrap(), [json!({"pdno":"AAPL"})]);
        let price = api
            .lookup(
                &keys,
                Inquiry::Quote {
                    exchange: "AMX".into(),
                    symbol: "SPY".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(number(&price), Some(583.0));
        mock.await.unwrap();
    }
}
