//! 토스증권의 계좌, 보유 주식, 현재가와 환율을 읽기 전용으로 조회한다.
use std::{sync::LazyLock, time::Duration};

use anyhow::{Context, Result, ensure};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::{
    sync::Mutex,
    time::{Instant, sleep_until},
};

use super::{
    ApiErrorKind, Fields,
    brokers::account_key,
    market::{number, response},
    tokens::{AccessToken, TokenCache, select_fields},
    worker,
};
use crate::{
    family::Store,
    kb::{http_client, limited_body},
};

pub(super) const PROVIDER: &str = "toss";
pub(super) const KEY_FIELDS: &[&str] = &["client_id", "client_secret"];
pub(super) const QUOTE_LIMIT: usize = 200;

const ACCOUNT_PATH: &str = "/api/v1/accounts";
const ACCOUNT_HEADER: &str = "X-Tossinvest-Account";
// 같은 Client ID의 새 토큰은 기존 토큰을 무효화하므로 원장 간에 재사용한다.
static API: LazyLock<Api> = LazyLock::new(Api::new);

pub(super) fn account_number(value: &str) -> Result<String> {
    account_key(value).context("토스증권 계좌번호를 확인하세요")
}

pub(super) fn keys(fields: &Fields) -> Result<Fields> {
    select_fields(
        fields,
        KEY_FIELDS,
        "토스증권 Client ID와 Client Secret을 등록하세요",
    )
}

pub(super) fn is_symbol(symbol: &str) -> bool {
    !symbol.is_empty()
        && symbol
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Inquiry {
    Verify { account: Option<String> },
    Holdings { account: String },
    Quotes { symbols: Vec<String> },
    ExchangeRate,
}

#[derive(Deserialize)]
struct Account {
    #[serde(rename = "accountNo")]
    number: String,
    #[serde(rename = "accountSeq")]
    sequence: i64,
    #[serde(rename = "accountType")]
    account_type: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Quote {
    pub symbol: String,
    pub currency: String,
    pub last_price: String,
}

#[derive(Deserialize)]
struct Response<T> {
    result: T,
}

struct Api {
    client: reqwest::Client,
    base: String,
    tokens: TokenCache,
    next_account_request: Mutex<Option<Instant>>,
}

impl Api {
    fn new() -> Self {
        Self {
            client: http_client(),
            base: "https://openapi.tossinvest.com".into(),
            tokens: TokenCache::default(),
            next_account_request: Mutex::default(),
        }
    }

    async fn token(&self, keys: &Fields, rejected: Option<&str>) -> Result<String> {
        let issue = async {
            let body = response(
                self.client
                    .post(format!("{}/oauth2/token", self.base))
                    .form(&[
                        ("grant_type", "client_credentials"),
                        ("client_id", keys["client_id"].as_str()),
                        ("client_secret", keys["client_secret"].as_str()),
                    ]),
            )
            .await?;
            let value = body["access_token"]
                .as_str()
                .filter(|token| !token.is_empty())
                .context("토스증권 토큰이 없습니다")?
                .to_owned();
            let lifetime = body["expires_in"]
                .as_u64()
                .filter(|seconds| *seconds > 0)
                .context("토스증권 토큰 유효기간이 없습니다")?;
            let expires = std::time::Instant::now()
                + Duration::from_secs(lifetime.min(86400).saturating_sub(60));
            Ok(AccessToken { value, expires })
        };
        self.tokens.get(keys, rejected, issue).await
    }

    async fn get<T: DeserializeOwned>(
        &self,
        keys: &Fields,
        path: &str,
        params: &[(&str, &str)],
        account: Option<i64>,
    ) -> Result<T> {
        let mut rejected = None::<String>;
        loop {
            let token = self.token(keys, rejected.as_deref()).await?;
            if path == ACCOUNT_PATH {
                let mut next = self.next_account_request.lock().await;
                if let Some(at) = *next {
                    sleep_until(at).await;
                }
                *next = Some(Instant::now() + Duration::from_secs(1));
            }
            let mut request = self
                .client
                .get(format!("{}{path}", self.base))
                .bearer_auth(&token)
                .query(params);
            if let Some(account) = account {
                request = request.header(ACCOUNT_HEADER, account.to_string());
            }
            let res = request.send().await?;
            if res.status() == StatusCode::UNAUTHORIZED && rejected.is_none() {
                rejected = Some(token);
                continue;
            }
            let body = limited_body(res, 4 * 1024 * 1024).await?;
            return Ok(serde_json::from_slice::<Response<T>>(&body)?.result);
        }
    }

    async fn account_sequence(&self, keys: &Fields, account: &str) -> Result<i64> {
        let number = account_number(account)?;
        let accounts: Vec<Account> = self.get(keys, ACCOUNT_PATH, &[], None).await?;
        let mut matches = accounts.into_iter().filter(|account| {
            account.account_type == "BROKERAGE"
                && account_key(&account.number).as_ref() == Some(&number)
        });
        let account = matches.next().ok_or(ApiErrorKind::AccountMismatch)?;
        ensure!(
            matches.next().is_none(),
            "토스증권 계좌번호가 중복 반환되었습니다"
        );
        Ok(account.sequence)
    }

    async fn lookup(&self, fields: &Fields, inquiry: Inquiry) -> Result<Value> {
        let keys = keys(fields)?;
        match inquiry {
            Inquiry::Verify {
                account: Some(account),
            } => {
                self.account_sequence(&keys, &account).await?;
                Ok(Value::Null)
            }
            Inquiry::Verify { account: None } => {
                self.token(&keys, None).await?;
                Ok(Value::Null)
            }
            Inquiry::Holdings { account } => {
                let account = self.account_sequence(&keys, &account).await?;
                let data: Value = self
                    .get(&keys, "/api/v1/holdings", &[], Some(account))
                    .await?;
                Ok(data)
            }
            Inquiry::Quotes { symbols } => {
                ensure!(
                    !symbols.is_empty()
                        && symbols.len() <= QUOTE_LIMIT
                        && symbols.iter().all(|symbol| is_symbol(symbol)),
                    "토스증권 종목코드를 확인하세요"
                );
                let joined = symbols.join(",");
                let quotes: Vec<Quote> = self
                    .get(&keys, "/api/v1/prices", &[("symbols", &joined)], None)
                    .await?;
                Ok(serde_json::to_value(quotes)?)
            }
            Inquiry::ExchangeRate => {
                let rate: Value = self
                    .get(
                        &keys,
                        "/api/v1/exchange-rate",
                        &[("baseCurrency", "USD"), ("quoteCurrency", "KRW")],
                        None,
                    )
                    .await?;
                ensure!(
                    rate["baseCurrency"] == "USD" && rate["quoteCurrency"] == "KRW",
                    "토스증권 환율 통화가 일치하지 않습니다"
                );
                let rate = number(&rate["midRate"])
                    .filter(|value| *value > 0.0)
                    .context("토스증권 USD 매매기준율이 없습니다")?;
                Ok(json!({"USD": rate}))
            }
        }
    }
}

pub(super) async fn lookup(fields: &Fields, inquiry: Inquiry) -> Result<Value> {
    API.lookup(fields, inquiry).await
}

pub(super) async fn query(store: &Store, fields: &Fields, inquiry: Inquiry) -> Result<Value> {
    if crate::envelope::enabled() {
        let keys = keys(fields)?;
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
    async fn authenticates_and_uses_the_verified_account_for_holdings() -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let api = Api {
            base: format!("http://{}", listener.local_addr()?),
            ..Api::new()
        };
        let accounts = json!({"result":[
            {"accountNo":"99999999999","accountSeq":2,"accountType":"BROKERAGE"},
            {"accountNo":"01234567890","accountSeq":7,"accountType":"BROKERAGE"}
        ]});
        let responses = [
            (
                "POST",
                "/oauth2/token",
                json!({"access_token":"fixture-token","token_type":"Bearer","expires_in":86400}),
            ),
            ("GET", ACCOUNT_PATH, accounts.clone()),
            ("GET", "/api/v1/holdings", json!({"result":{"items":[]}})),
            (
                "GET",
                "/api/v1/prices?symbols=005930%2CAAPL",
                json!({"result":[
                    {"symbol":"005930","currency":"KRW","lastPrice":"72000"},
                    {"symbol":"AAPL","currency":"USD","lastPrice":"185.70"}
                ]}),
            ),
            (
                "GET",
                "/api/v1/exchange-rate?baseCurrency=USD&quoteCurrency=KRW",
                json!({"result":{"baseCurrency":"USD","quoteCurrency":"KRW","midRate":"1375.25","rate":"1380.50"}}),
            ),
            ("GET", ACCOUNT_PATH, accounts),
        ];
        let mock = tokio::spawn(async move {
            for (method, path, body) in responses {
                let (stream, _) = listener.accept().await?;
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                stream.read_line(&mut request).await?;
                assert_eq!(request, format!("{method} {path} HTTP/1.1\r\n"));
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
                if method == "POST" {
                    assert_eq!(headers["content-type"], "application/x-www-form-urlencoded");
                    let mut form = vec![0; headers["content-length"].parse()?];
                    stream.read_exact(&mut form).await?;
                    assert_eq!(form, b"grant_type=client_credentials&client_id=fixture-client&client_secret=fixture%2Bsecret");
                } else {
                    assert_eq!(headers["authorization"], "Bearer fixture-token");
                }
                let header = ACCOUNT_HEADER.to_ascii_lowercase();
                if path == "/api/v1/holdings" {
                    assert_eq!(headers[&header], "7");
                } else {
                    assert!(!headers.contains_key(&header));
                }
                let body = body.to_string();
                stream.write_all(format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                ).as_bytes()).await?;
            }
            Ok::<_, anyhow::Error>(())
        });
        let fields = Fields::from([
            ("client_id".into(), "fixture-client".into()),
            ("client_secret".into(), "fixture+secret".into()),
        ]);
        let holdings = api
            .lookup(
                &fields,
                Inquiry::Holdings {
                    account: "012-34567890".into(),
                },
            )
            .await?;
        assert_eq!(holdings["items"], json!([]));
        let prices = api
            .lookup(
                &fields,
                Inquiry::Quotes {
                    symbols: vec!["005930".into(), "AAPL".into()],
                },
            )
            .await?;
        assert_eq!(prices[1]["lastPrice"], "185.70");
        assert_eq!(
            api.lookup(&fields, Inquiry::ExchangeRate).await?,
            json!({"USD":1375.25})
        );
        let error = api
            .lookup(
                &fields,
                Inquiry::Holdings {
                    account: "11234567890".into(),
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
