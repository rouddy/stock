//! 키움증권 실전계좌의 국내·미국주식 읽기 전용 REST API.
use std::{collections::HashSet, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use chrono::{NaiveDateTime, Utc};
use reqwest::{StatusCode, header::CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    sync::Mutex,
    time::{Instant, sleep_until},
};

use super::{
    ApiErrorKind, Fields,
    brokers::{Balances, account_key},
    kst,
    market::{number, response},
    tokens::{AccessToken, TokenCache, api_keys},
    worker,
};
use crate::{
    family::Store,
    kb::{http_client, limited_body},
};

pub(super) const PROVIDER: &str = "kiwoom_rest";
const BASE: &str = "https://api.kiwoom.com";
const KOREA_ACCOUNT: &str = "/api/dostk/acnt";
const US_ACCOUNT: &str = "/api/us/acnt";
const JSON_CONTENT_TYPE: &str = "application/json;charset=UTF-8";

pub(super) fn is_quote_exchange(exchange: &str) -> bool {
    matches!(exchange, "KRX" | "NAS" | "NYS" | "AMX")
}

pub(super) fn is_domestic_symbol(symbol: &str) -> bool {
    symbol.len() == 6 && symbol.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

pub(super) fn is_us_symbol(symbol: &str) -> bool {
    !symbol.is_empty()
        && symbol.len() <= 12
        && symbol
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
        && symbol.bytes().any(|byte| byte.is_ascii_alphabetic())
}

pub(super) fn account_number(value: &str) -> Result<String> {
    account_key(value)
        .filter(|account| account.len() == 10)
        .context("키움증권 계좌번호 10자리를 입력하세요")
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Inquiry {
    Verify { account: Option<String> },
    Balances { account: String },
    Quote { exchange: String, symbol: String },
}

#[derive(Default)]
struct RequestTimes {
    korea: Option<Instant>,
    us: Option<Instant>,
    korea_balance: Option<Instant>,
}

pub(crate) struct Api {
    client: reqwest::Client,
    base: String,
    tokens: TokenCache,
    next_request: Mutex<RequestTimes>,
}

impl Api {
    pub(crate) fn new() -> Self {
        Self {
            client: http_client(),
            base: BASE.into(),
            tokens: TokenCache::default(),
            next_request: Mutex::default(),
        }
    }

    async fn token(&self, keys: &Fields, rejected: Option<&str>) -> Result<String> {
        let app_key = keys.get("app_key").context("키움증권 App Key가 없습니다")?;
        let secret = keys
            .get("app_secret")
            .context("키움증권 App Secret이 없습니다")?;
        let issue = async {
            let request = self.client.post(format!("{}/oauth2/token", self.base))
                .header(CONTENT_TYPE, JSON_CONTENT_TYPE)
                .json(&json!({"grant_type":"client_credentials", "appkey":app_key, "secretkey":secret}));
            let body = response(request).await?;
            ensure!(
                number(&body["return_code"]) == Some(0.0),
                ApiErrorKind::UpstreamRejected
            );
            let value = body["token"]
                .as_str()
                .filter(|value| !value.is_empty())
                .context("키움증권 토큰이 없습니다")?
                .to_owned();
            let now = kst(Utc::now());
            let expires = NaiveDateTime::parse_from_str(
                body["expires_dt"]
                    .as_str()
                    .context("키움증권 토큰 만료 시각이 없습니다")?,
                "%Y%m%d%H%M%S",
            )?
            .and_local_timezone(*now.offset())
            .single()
            .context("키움증권 토큰 만료 시각 오류")?;
            let lifetime = (expires - now)
                .to_std()
                .context("키움증권 토큰이 만료되었습니다")?;
            Ok(AccessToken {
                value,
                expires: std::time::Instant::now()
                    + lifetime
                        .min(Duration::from_secs(86400))
                        .saturating_sub(Duration::from_secs(60)),
            })
        };
        self.tokens.get(keys, rejected, issue).await
    }

    async fn pace(&self, path: &str, tr: &str) {
        let mut next = self.next_request.lock().await;
        let us = path.starts_with("/api/us/");
        let balance = tr == "kt00018";
        let market_time = if us { next.us } else { next.korea };
        let balance_time = if balance { next.korea_balance } else { None };
        if let Some(wait_until) = market_time.max(balance_time) {
            sleep_until(wait_until).await;
        }
        let now = Instant::now();
        // 국내는 초당 5회, 국내 잔고는 1회, 미국은 피크타임 기준 초당 3회.
        if us {
            next.us = Some(now + Duration::from_millis(334));
        } else {
            next.korea = Some(now + Duration::from_millis(200));
        }
        if balance {
            next.korea_balance = Some(now + Duration::from_secs(1));
        }
    }

    async fn post(
        &self,
        keys: &Fields,
        path: &str,
        tr: &str,
        cursor: Option<&str>,
        body: &Value,
    ) -> Result<(Value, Option<String>)> {
        let mut rejected = None::<String>;
        loop {
            let token = self.token(keys, rejected.as_deref()).await?;
            self.pace(path, tr).await;
            let mut request = self
                .client
                .post(format!("{}{path}", self.base))
                .bearer_auth(&token)
                .header("api-id", tr)
                .header(CONTENT_TYPE, JSON_CONTENT_TYPE)
                .json(body);
            if let Some(cursor) = cursor {
                request = request.header("cont-yn", "Y").header("next-key", cursor);
            }
            let res = request.send().await?;
            if res.status() == StatusCode::UNAUTHORIZED && rejected.is_none() {
                rejected = Some(token);
                continue;
            }
            let headers = res.headers();
            if let Some(response_tr) = headers.get("api-id") {
                ensure!(
                    response_tr.to_str()?.eq_ignore_ascii_case(tr),
                    "키움증권 조회 코드가 일치하지 않습니다"
                );
            }
            let next = if headers.get("cont-yn").is_some_and(|value| value == "Y") {
                let key = headers
                    .get("next-key")
                    .and_then(|value| value.to_str().ok())
                    .filter(|key| !key.trim().is_empty())
                    .context("키움증권 다음 페이지 키가 없습니다")?;
                Some(key.to_owned())
            } else {
                None
            };
            let data: Value = serde_json::from_slice(&limited_body(res, 4 * 1024 * 1024).await?)?;
            ensure!(
                number(&data["return_code"]) == Some(0.0),
                ApiErrorKind::UpstreamRejected
            );
            return Ok((data, next));
        }
    }

    async fn verify_account(&self, keys: &Fields, expected: Option<&str>) -> Result<()> {
        let (data, _) = self
            .post(keys, KOREA_ACCOUNT, "ka00001", None, &json!({}))
            .await?;
        let number = account_number(
            data["acctNo"]
                .as_str()
                .context("키움증권 연결 계좌번호가 없습니다")?,
        )?;
        if let Some(expected) = expected {
            ensure!(
                number == account_number(expected)?,
                ApiErrorKind::AccountMismatch
            );
        }
        Ok(())
    }

    async fn balance(&self, keys: &Fields, us: bool) -> Result<Vec<Value>> {
        let (path, tr, list, input) = if us {
            (
                US_ACCOUNT,
                "ust21070",
                "result_list",
                json!({"stex_tp":"", "stk_cd":""}),
            )
        } else {
            (
                KOREA_ACCOUNT,
                "kt00018",
                "acnt_evlt_remn_indv_tot",
                json!({"qry_tp":"1", "dmst_stex_tp":"KRX"}),
            )
        };
        let mut cursor = None::<String>;
        let mut seen = HashSet::new();
        let mut output = Vec::new();
        for _ in 0..100 {
            let (mut data, next) = self.post(keys, path, tr, cursor.as_deref(), &input).await?;
            let Value::Array(page) = data[list].take() else {
                bail!("키움증권 보유종목 목록이 없습니다")
            };
            if let Some(key) = &next {
                ensure!(
                    !page.is_empty() && seen.insert(key.clone()),
                    "키움증권 잔고 페이지가 반복되거나 비어 있습니다"
                );
            }
            output.extend(page);
            if next.is_none() {
                return Ok(output);
            }
            cursor = next;
        }
        bail!("키움증권 잔고 마지막 페이지를 확인할 수 없습니다")
    }

    async fn quote(&self, keys: &Fields, exchange: &str, symbol: &str) -> Result<f64> {
        let (path, tr, input) = match exchange {
            "KRX" => {
                ensure!(
                    is_domestic_symbol(symbol),
                    "키움증권 국내 종목코드는 6자리여야 합니다"
                );
                ("/api/dostk/stkinfo", "ka10001", json!({"stk_cd":symbol}))
            }
            "NAS" | "NYS" | "AMX" => {
                ensure!(is_us_symbol(symbol), "키움증권 미국 종목코드를 확인하세요");
                let market = match exchange {
                    "NAS" => "ND",
                    "NYS" => "NY",
                    _ => "NA",
                };
                (
                    "/api/us/mrkcond",
                    "usa20100",
                    json!({"stex_tp":market, "stk_cd":symbol}),
                )
            }
            _ => bail!("키움증권은 국내 및 미국 주식 시세를 지원합니다"),
        };
        let (data, _) = self.post(keys, path, tr, None, &input).await?;
        number(&data["cur_prc"])
            .map(f64::abs)
            .filter(|price| *price > 0.0)
            .context("키움증권 현재가가 없습니다")
    }

    pub(super) async fn lookup(&self, keys: &Fields, inquiry: Inquiry) -> Result<Value> {
        match inquiry {
            Inquiry::Verify { account } => {
                self.verify_account(keys, account.as_deref()).await?;
                Ok(Value::Null)
            }
            Inquiry::Balances { account } => {
                self.verify_account(keys, Some(&account)).await?;
                let domestic = self.balance(keys, false).await.ok();
                let overseas = self.balance(keys, true).await.ok();
                Ok(serde_json::to_value(Balances { domestic, overseas })?)
            }
            Inquiry::Quote { exchange, symbol } => {
                Ok(json!(self.quote(keys, &exchange, &symbol).await?))
            }
        }
    }
}

pub(super) async fn query(store: &Store, fields: &Fields, inquiry: Inquiry) -> Result<Value> {
    let keys = api_keys(fields, "키움증권")?;
    if crate::envelope::enabled() {
        worker::api(
            store.db.id,
            PROVIDER,
            &keys,
            "kiwoom",
            serde_json::to_value(inquiry)?,
        )
        .await
    } else {
        store.kiwoom.lookup(&keys, inquiry).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    #[tokio::test]
    async fn official_requests_reuse_token_follow_pages_and_check_account() -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let api = Api {
            base: format!("http://{}", listener.local_addr()?),
            ..Api::new()
        };
        let account = "0123456701";
        let expiration = (kst(Utc::now()) + chrono::Duration::hours(24))
            .format("%Y%m%d%H%M%S")
            .to_string();
        let domestic = json!({"qry_tp":"1", "dmst_stex_tp":"KRX"});
        let requests = [
            (
                "/oauth2/token",
                "",
                "",
                json!({"grant_type":"client_credentials", "appkey":"key", "secretkey":"secret"}),
                json!({"return_code":0, "token":"fixture-token", "expires_dt":expiration}),
            ),
            (
                KOREA_ACCOUNT,
                "ka00001",
                "",
                json!({}),
                json!({"return_code":0, "acctNo":account}),
            ),
            (
                KOREA_ACCOUNT,
                "kt00018",
                "",
                domestic.clone(),
                json!({"return_code":0, "acnt_evlt_remn_indv_tot":[{"stk_cd":"A005930"}]}),
            ),
            (
                KOREA_ACCOUNT,
                "kt00018",
                "page-2",
                domestic,
                json!({"return_code":0, "acnt_evlt_remn_indv_tot":[{"stk_cd":"A000660"}]}),
            ),
            (
                US_ACCOUNT,
                "ust21070",
                "",
                json!({"stex_tp":"", "stk_cd":""}),
                json!({"return_code":0, "result_list":[{"stk_cd":"AAPL"}]}),
            ),
            (
                "/api/dostk/stkinfo",
                "ka10001",
                "",
                json!({"stk_cd":"005930"}),
                json!({"return_code":0, "cur_prc":"-00057200"}),
            ),
            (
                "/api/us/mrkcond",
                "usa20100",
                "",
                json!({"stex_tp":"ND", "stk_cd":"NVDA"}),
                json!({"return_code":0, "cur_prc":"+142.25"}),
            ),
            (
                KOREA_ACCOUNT,
                "ka00001",
                "",
                json!({}),
                json!({"return_code":0, "acctNo":account}),
            ),
        ];
        let mock = tokio::spawn(async move {
            for (call, (path, tr, cursor, body, response)) in requests.into_iter().enumerate() {
                let (stream, _) = listener.accept().await?;
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                stream.read_line(&mut request).await?;
                assert_eq!(request, format!("POST {path} HTTP/1.1\r\n"));
                let mut headers = Fields::new();
                loop {
                    let mut line = String::new();
                    ensure!(
                        stream.read_line(&mut line).await? != 0,
                        "unexpected request EOF"
                    );
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
                }
                let mut input = vec![0; headers["content-length"].parse()?];
                stream.read_exact(&mut input).await?;
                assert_eq!(headers["content-type"], JSON_CONTENT_TYPE);
                assert_eq!(serde_json::from_slice::<Value>(&input)?, body);
                if !tr.is_empty() {
                    assert_eq!(headers["api-id"], tr);
                    assert_eq!(headers["authorization"], "Bearer fixture-token");
                }
                if cursor.is_empty() {
                    assert!(!headers.contains_key("next-key"));
                } else {
                    assert_eq!(headers["next-key"], cursor);
                    assert_eq!(headers["cont-yn"], "Y");
                }
                let continuation = if call == 2 {
                    "cont-yn: Y\r\nnext-key: page-2\r\n"
                } else {
                    ""
                };
                let response = response.to_string();
                stream.write_all(format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n{continuation}Content-Length: {}\r\n\r\n{response}",
                    response.len()
                ).as_bytes()).await?;
            }
            Ok::<_, anyhow::Error>(())
        });
        let keys = Fields::from([
            ("app_key".into(), "key".into()),
            ("app_secret".into(), "secret".into()),
        ]);
        let balances: Balances = serde_json::from_value(
            api.lookup(
                &keys,
                Inquiry::Balances {
                    account: "0123-456701".into(),
                },
            )
            .await?,
        )?;
        assert_eq!(
            balances.domestic.unwrap(),
            [json!({"stk_cd":"A005930"}), json!({"stk_cd":"A000660"})]
        );
        assert_eq!(balances.overseas.unwrap(), [json!({"stk_cd":"AAPL"})]);
        assert_eq!(api.quote(&keys, "KRX", "005930").await?, 57_200.0);
        assert_eq!(api.quote(&keys, "NAS", "NVDA").await?, 142.25);
        let error = api
            .lookup(
                &keys,
                Inquiry::Balances {
                    account: "1123456701".into(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<ApiErrorKind>(),
            Some(ApiErrorKind::AccountMismatch)
        ));
        mock.await??;
        Ok(())
    }
}
