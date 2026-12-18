//! LS증권 개인 실전계좌의 국내·미국주식 읽기 전용 Open API.
use std::{
    collections::HashSet,
    sync::LazyLock,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use reqwest::{StatusCode, header::CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    sync::Mutex,
    time::{Instant as TokioInstant, sleep_until},
};

use super::{
    ApiErrorKind, Fields,
    brokers::{Balances, account_key},
    kst,
    market::{is_domestic_symbol, is_us_symbol, number, response},
    tokens::{AccessToken, TokenCache, api_keys},
    worker,
};
use crate::{
    family::Store,
    kb::{http_client, limited_body},
};

pub(super) const PROVIDER: &str = "ls";

const DOMESTIC: &str = "CSPAQ12300";
const OVERSEAS: &str = "COSOQ00201";
static API: LazyLock<Api> = LazyLock::new(Api::new);

pub(super) fn account_number(value: &str) -> Result<String> {
    account_key(value).context("LS증권 계좌번호를 확인하세요")
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Inquiry {
    Verify { account: Option<String> },
    Balances { account: String },
    Quote { exchange: String, symbol: String },
}

struct Api {
    client: reqwest::Client,
    base: String,
    tokens: TokenCache,
    next_balance: Mutex<Option<TokioInstant>>,
    next_quote: Mutex<Option<TokioInstant>>,
}

impl Api {
    fn new() -> Self {
        Self {
            client: http_client(),
            base: "https://openapi.ls-sec.co.kr:8080".into(),
            tokens: TokenCache::default(),
            next_balance: Mutex::default(),
            next_quote: Mutex::default(),
        }
    }

    async fn token(&self, keys: &Fields, rejected: Option<&str>) -> Result<String> {
        let issue = async {
            let request = self
                .client
                .post(format!("{}/oauth2/token", self.base))
                .form(&[
                    ("grant_type", "client_credentials"),
                    ("appkey", keys["app_key"].as_str()),
                    ("appsecretkey", keys["app_secret"].as_str()),
                    ("scope", "oob"),
                ]);
            let body = response(request).await?;
            let value = body["access_token"]
                .as_str()
                .filter(|value| !value.is_empty())
                .context(ApiErrorKind::MissingToken)?
                .to_owned();
            // 가이드 표에는 expire_in, 시작하기 예제에는 expires_in으로 표기된다.
            let lifetime = [&body["expires_in"], &body["expire_in"]]
                .into_iter()
                .find_map(|field| field.as_u64().or_else(|| field.as_str()?.parse().ok()))
                .filter(|seconds| *seconds > 0)
                .context("LS증권 토큰 유효기간이 없습니다")?;
            let expires =
                Instant::now() + Duration::from_secs(lifetime.min(86400).saturating_sub(60));
            Ok(AccessToken { value, expires })
        };
        self.tokens.get(keys, rejected, issue).await
    }

    async fn post(
        &self,
        keys: &Fields,
        path: &str,
        tr: &str,
        body: &Value,
        cursor: Option<&str>,
    ) -> Result<(Value, Option<String>)> {
        let mut rejected = None::<String>;
        loop {
            let token = self.token(keys, rejected.as_deref()).await?;
            let (requests, delay) = if matches!(tr, DOMESTIC | OVERSEAS) {
                (&self.next_balance, Duration::from_secs(1))
            } else {
                (&self.next_quote, Duration::from_millis(100))
            };
            {
                let mut next = requests.lock().await;
                if let Some(at) = *next {
                    sleep_until(at).await;
                }
                *next = Some(TokioInstant::now() + delay);
            }
            let result = self
                .client
                .post(format!("{}{path}", self.base))
                .bearer_auth(&token)
                .header(CONTENT_TYPE, "application/json; charset=utf-8")
                .header("tr_cd", tr)
                .header("tr_cont", if cursor.is_some() { "Y" } else { "N" })
                .header("tr_cont_key", cursor.unwrap_or(""))
                .header("mac_address", "")
                .json(body)
                .send()
                .await?;
            if result.status() == StatusCode::UNAUTHORIZED && rejected.is_none() {
                rejected = Some(token);
                continue;
            }
            result.error_for_status_ref()?;
            let headers = result.headers();
            let next = match headers
                .get("tr_cont")
                .map(|value| value.to_str())
                .transpose()?
            {
                Some("Y") => {
                    let key = headers
                        .get("tr_cont_key")
                        .and_then(|value| value.to_str().ok())
                        .filter(|key| !key.trim().is_empty())
                        .context("LS증권 잔고 다음 페이지 키가 없습니다")?;
                    Some(key.to_owned())
                }
                Some("N" | "") | None => None,
                _ => bail!("LS증권 연속 조회 응답이 올바르지 않습니다"),
            };
            if let Some(response_tr) = headers.get("tr_cd") {
                ensure!(
                    response_tr.to_str()?.eq_ignore_ascii_case(tr),
                    "LS증권 조회 코드가 일치하지 않습니다"
                );
            }
            let data: Value =
                serde_json::from_slice(&limited_body(result, 4 * 1024 * 1024).await?)?;
            ensure!(
                matches!(
                    (tr, data["rsp_cd"].as_str()),
                    (_, Some("00000")) | (DOMESTIC, Some("00136")) | (OVERSEAS, Some("00001"))
                ),
                ApiErrorKind::UpstreamRejected
            );
            return Ok((data, next));
        }
    }

    async fn balance(
        &self,
        keys: &Fields,
        account: &str,
        us: bool,
        verified: bool,
    ) -> Result<Vec<Value>> {
        let (path, tr, body, rows_block) = if us {
            let date = kst(Utc::now()).format("%Y%m%d").to_string();
            (
                "/overseas-stock/accno",
                OVERSEAS,
                json!({"COSOQ00201InBlock1":{"RecCnt":1,"BaseDt":date,"CrcyCode":"USD","AstkBalTpCode":"00"}}),
                "COSOQ00201OutBlock4",
            )
        } else {
            (
                "/stock/accno",
                DOMESTIC,
                json!({"CSPAQ12300InBlock1":{"RecCnt":1,"BalCreTp":"0","CmsnAppTpCode":"0","D2balBaseQryTp":"0","UprcTpCode":"0"}}),
                "CSPAQ12300OutBlock3",
            )
        };
        let account_block = format!("{tr}OutBlock1");
        let mut seen = HashSet::new();
        let mut cursor = None::<String>;
        let mut rows = Vec::new();
        for _ in 0..100 {
            let (mut data, next) = self.post(keys, path, tr, &body, cursor.as_deref()).await?;
            verify_account(&data[&account_block]["AcntNo"], account, us && verified)?;
            let Value::Array(page) = data[rows_block].take() else {
                bail!("LS증권 보유종목 목록이 없습니다");
            };
            if let Some(key) = &next {
                ensure!(
                    !page.is_empty() && seen.insert(key.clone()),
                    "LS증권 잔고 페이지가 반복되거나 비어 있습니다"
                );
            }
            rows.extend(page);
            if next.is_none() {
                return Ok(rows);
            }
            cursor = next;
        }
        bail!("LS증권 잔고 마지막 페이지를 확인할 수 없습니다")
    }

    async fn quote(&self, keys: &Fields, exchange: &str, symbol: &str) -> Result<f64> {
        let (path, tr, input, output, symbol_field, currency_field, currency) = if exchange == "KRX"
        {
            ensure!(
                is_domestic_symbol(symbol),
                "LS증권 국내 종목코드를 확인하세요"
            );
            (
                "/stock/market-data",
                "t1102",
                json!({"t1102InBlock":{"shcode":symbol,"exchgubun":"K"}}),
                "t1102OutBlock",
                "shcode",
                "tonghwa",
                "KRW",
            )
        } else {
            let code = match exchange {
                "NAS" => "82",
                "NYS" | "AMX" => "81",
                _ => bail!("LS증권은 국내 및 미국 주식 시세를 지원합니다"),
            };
            ensure!(is_us_symbol(symbol), "LS증권 미국 종목코드를 확인하세요");
            (
                "/overseas-stock/market-data",
                "g3101",
                json!({"g3101InBlock":{
                    "delaygb":"R","keysymbol":format!("{code}{symbol}"),"exchcd":code,"symbol":symbol
                }}),
                "g3101OutBlock",
                "symbol",
                "currency",
                "USD",
            )
        };
        let (data, _) = self.post(keys, path, tr, &input, None).await?;
        let quote = &data[output];
        ensure!(
            quote[symbol_field]
                .as_str()
                .is_some_and(|value| value.trim() == symbol),
            "LS증권 현재가 종목코드가 일치하지 않습니다"
        );
        ensure!(
            quote[currency_field]
                .as_str()
                .map(str::trim)
                .is_some_and(|value| value == currency || (currency == "KRW" && value.is_empty())),
            "LS증권 현재가 통화가 일치하지 않습니다"
        );
        number(&quote["price"])
            .filter(|value| *value > 0.0)
            .context("LS증권 현재가가 없습니다")
    }

    async fn lookup(&self, fields: &Fields, inquiry: Inquiry) -> Result<Value> {
        let keys = api_keys(fields, "LS증권")?;
        match inquiry {
            Inquiry::Verify { account: None } => {
                self.token(&keys, None).await?;
                Ok(Value::Null)
            }
            Inquiry::Verify {
                account: Some(account),
            } => {
                self.balance(&keys, &account_number(&account)?, false, false)
                    .await?;
                Ok(Value::Null)
            }
            Inquiry::Balances { account } => {
                let account = account_number(&account)?;
                let domestic = available(self.balance(&keys, &account, false, false).await)?;
                let overseas = available(
                    self.balance(&keys, &account, true, domestic.is_some())
                        .await,
                )?;
                Ok(serde_json::to_value(Balances { domestic, overseas })?)
            }
            Inquiry::Quote { exchange, symbol } => {
                Ok(json!(self.quote(&keys, &exchange, &symbol).await?))
            }
        }
    }
}

fn verify_account(raw: &Value, expected: &str, allow_masked: bool) -> Result<()> {
    let value = raw
        .as_str()
        .context("LS증권 잔고에 계좌번호가 없습니다")?
        .trim();
    if let Some(number) = account_key(value) {
        ensure!(number == expected, ApiErrorKind::AccountMismatch);
        return Ok(());
    }
    // 해외 잔고 예제의 가려진 계좌번호는 국내 잔고에서 같은 키를 확인한 경우에만 사용한다.
    let mask: String = value
        .chars()
        .filter(|character| !matches!(character, ' ' | '-'))
        .collect();
    ensure!(
        allow_masked && mask.contains('*') && mask.len() == expected.len(),
        "LS증권 잔고의 계좌번호를 확인할 수 없습니다"
    );
    ensure!(
        mask.bytes()
            .zip(expected.bytes())
            .all(|(actual, digit)| actual == b'*' || actual == digit),
        ApiErrorKind::AccountMismatch
    );
    Ok(())
}

fn available<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if matches!(
                error.downcast_ref::<ApiErrorKind>(),
                Some(ApiErrorKind::AccountMismatch)
            ) =>
        {
            Err(error)
        }
        Err(_) => Ok(None),
    }
}

pub(super) async fn lookup(fields: &Fields, inquiry: Inquiry) -> Result<Value> {
    API.lookup(fields, inquiry).await
}

pub(super) async fn query(store: &Store, fields: &Fields, inquiry: Inquiry) -> Result<Value> {
    if crate::envelope::enabled() {
        let keys = api_keys(fields, "LS증권")?;
        worker::api(
            store.db.id,
            PROVIDER,
            &keys,
            PROVIDER,
            serde_json::to_value(inquiry)?,
        )
        .await
    } else {
        lookup(fields, inquiry).await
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
    async fn verifies_account_and_follows_pages_before_using_masked_us_balances() -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let api = Api {
            base: format!("http://{}", listener.local_addr()?),
            ..Api::new()
        };
        let account = "01234567890";
        let date = kst(Utc::now()).format("%Y%m%d").to_string();
        let domestic = json!({"CSPAQ12300InBlock1":{
            "RecCnt":1,"BalCreTp":"0","CmsnAppTpCode":"0","D2balBaseQryTp":"0","UprcTpCode":"0"
        }});
        let requests = [
            (
                "/oauth2/token",
                "",
                "",
                Value::Null,
                json!({"access_token":"fixture","expire_in":"86400"}),
            ),
            (
                "/stock/accno",
                DOMESTIC,
                "",
                domestic.clone(),
                json!({
                    "rsp_cd":"00136","CSPAQ12300OutBlock1":{"AcntNo":account},
                    "CSPAQ12300OutBlock3":[{"IsuNo":"A005930"}]
                }),
            ),
            (
                "/stock/accno",
                DOMESTIC,
                "second",
                domestic.clone(),
                json!({
                    "rsp_cd":"00136","CSPAQ12300OutBlock1":{"AcntNo":account},
                    "CSPAQ12300OutBlock3":[{"IsuNo":"A000660"}]
                }),
            ),
            (
                "/overseas-stock/accno",
                OVERSEAS,
                "",
                json!({"COSOQ00201InBlock1":{
                    "RecCnt":1,"BaseDt":date,"CrcyCode":"USD","AstkBalTpCode":"00"
                }}),
                json!({"rsp_cd":"00001","COSOQ00201OutBlock1":{"AcntNo":"***********"},
                "COSOQ00201OutBlock4":[{"ShtnIsuNo":"TSLA"}]}),
            ),
            (
                "/stock/market-data",
                "t1102",
                "",
                json!({"t1102InBlock":{"shcode":"005930","exchgubun":"K"}}),
                json!({"rsp_cd":"00000","t1102OutBlock":{"shcode":"005930","tonghwa":"KRW","price":80000}}),
            ),
            (
                "/overseas-stock/market-data",
                "g3101",
                "",
                json!({"g3101InBlock":{
                    "delaygb":"R","keysymbol":"82TSLA","exchcd":"82","symbol":"TSLA"
                }}),
                json!({"rsp_cd":"00000","g3101OutBlock":{"symbol":"TSLA","currency":"USD","price":"283.8200"}}),
            ),
            (
                "/stock/accno",
                DOMESTIC,
                "",
                domestic,
                json!({
                    "rsp_cd":"00136","CSPAQ12300OutBlock1":{"AcntNo":account},"CSPAQ12300OutBlock3":[]
                }),
            ),
        ];
        let mock = tokio::spawn(async move {
            for (index, (path, tr, cursor, body, response)) in requests.into_iter().enumerate() {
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
                        "요청 헤더가 중간에 끊겼습니다"
                    );
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
                }
                let mut input = vec![0; headers["content-length"].parse()?];
                stream.read_exact(&mut input).await?;
                if tr.is_empty() {
                    assert_eq!(headers["content-type"], "application/x-www-form-urlencoded");
                    assert_eq!(input, b"grant_type=client_credentials&appkey=fixture-key&appsecretkey=fixture-secret&scope=oob");
                } else {
                    assert_eq!(headers["authorization"], "Bearer fixture");
                    assert_eq!(headers["tr_cd"], tr);
                    assert_eq!(
                        headers["tr_cont"],
                        if cursor.is_empty() { "N" } else { "Y" }
                    );
                    assert_eq!(headers["tr_cont_key"], cursor);
                    assert_eq!(serde_json::from_slice::<Value>(&input)?, body);
                }
                let headers = if index == 1 {
                    "tr_cont: Y\r\ntr_cont_key: second\r\n"
                } else {
                    ""
                };
                let response = response.to_string();
                stream.write_all(format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\n\r\n{response}",
                    response.len()
                ).as_bytes()).await?;
            }
            Ok::<_, anyhow::Error>(())
        });
        let fields = Fields::from([
            ("app_key".into(), "fixture-key".into()),
            ("app_secret".into(), "fixture-secret".into()),
        ]);
        let balances: Balances = serde_json::from_value(
            api.lookup(
                &fields,
                Inquiry::Balances {
                    account: account.into(),
                },
            )
            .await?,
        )?;
        assert_eq!(balances.domestic.unwrap().len(), 2);
        assert_eq!(balances.overseas.unwrap(), [json!({"ShtnIsuNo":"TSLA"})]);
        assert_eq!(api.quote(&fields, "KRX", "005930").await?, 80_000.0);
        assert_eq!(api.quote(&fields, "NAS", "TSLA").await?, 283.82);
        let error = api
            .lookup(
                &fields,
                Inquiry::Balances {
                    account: "11234567890".into(),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<ApiErrorKind>(),
            Some(ApiErrorKind::AccountMismatch)
        ));
        assert!(verify_account(&json!("***********"), account, false).is_err());
        assert!(verify_account(&json!("*********91"), account, true).is_err());
        mock.await??;
        Ok(())
    }
}
