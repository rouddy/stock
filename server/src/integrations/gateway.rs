//! 워커 Pod 안에서만 접근 가능한 API 호출기. DB와 개인키를 마운트하지 않는다.
use super::{Fields, market};
use crate::kb::Kb;
use anyhow::{Result, anyhow};
use rocket::{State, http::Status, serde::json::Json};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, time::Instant};
use tokio::sync::Mutex;

// 조회 단계와 기존 호출자가 받는 오류를 함께 유지한다.
pub(crate) type ApiLookupResult = Result<Value, (&'static str, anyhow::Error)>;

#[derive(Debug)]
pub(crate) enum ApiErrorKind {
    UpstreamRejected,
    MissingToken,
    MissingResponseBody,
}

impl ApiErrorKind {
    fn code(&self) -> &'static str {
        match self {
            Self::UpstreamRejected => "upstream_rejected",
            Self::MissingToken => "missing_token",
            Self::MissingResponseBody => "missing_response_body",
        }
    }
}

impl std::fmt::Display for ApiErrorKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for ApiErrorKind {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    provider: String,
    operation: String,
    fields: Fields,
    input: Value,
    binding: String,
}

struct Gateway {
    kb: Kb,
    quotes: Mutex<Option<(String, market::Session)>>,
}

impl Gateway {
    async fn run(&self, job: Lookup) -> ApiLookupResult {
        let Lookup {
            provider,
            operation,
            fields,
            input,
            binding,
        } = job;
        match (provider.as_str(), operation.as_str()) {
            ("", "kb" | "verify") => {
                let inquiry = if operation == "kb" {
                    Some(
                        serde_json::from_value(input)
                            .map_err(|e| ("request_validation", e.into()))?,
                    )
                } else {
                    None
                };
                self.kb.lookup(&fields, binding.as_bytes(), inquiry).await
            }
            ("koreaexim" | "hana", "fx") => {
                let stage = if fields.contains_key("api_key") {
                    "fx_lookup"
                } else {
                    "credential_validation"
                };
                market::rates(&provider, &fields)
                    .await
                    .map(|rates| json!(rates))
                    .map_err(|e| (stage, e))
            }
            ("korsec" | "kiwoom", "verify" | "quote") => {
                if !fields.contains_key("app_key") || !fields.contains_key("app_secret") {
                    return Err(("credential_validation", anyhow!("인증 정보 누락")));
                }
                let mut cache = self.quotes.lock().await;
                if operation == "verify"
                    || !matches!(&*cache,Some((id,s)) if id==&binding && s.expires>Instant::now())
                {
                    *cache = Some((
                        binding,
                        market::issue_quote_session(&provider, &fields)
                            .await
                            .map_err(|e| ("token_issue", e))?,
                    ));
                }
                if operation == "verify" {
                    return Ok(Value::Null);
                }
                let symbol = serde_json::from_value::<String>(input)
                    .map_err(|e| ("request_validation", e.into()))?;
                let session = &cache.as_ref().unwrap().1;
                market::worker_price(&provider, &fields, session, &symbol)
                    .await
                    .map(|price| json!(price))
                    .map_err(|e| ("quote_lookup", e))
            }
            _ => Err(("request_validation", anyhow!("지원하지 않는 조회입니다"))),
        }
    }
}

fn failure_details(stage: &str, error: &anyhow::Error) -> (&'static str, Option<u16>) {
    if let Some(kind) = error.downcast_ref::<ApiErrorKind>() {
        return (kind.code(), None);
    }
    if let Some(http) = error.downcast_ref::<reqwest::Error>() {
        let status = http.status().map(|status| status.as_u16());
        let error_type = match status {
            Some(401 | 403) => "authorization_rejected",
            Some(429) => "rate_limited",
            Some(_) => "http_error",
            None if http.is_timeout() => "timeout",
            None if http.is_connect() => "connection_failed",
            None if http.is_body() => "response_read_failed",
            None => "request_failed",
        };
        return (error_type, status);
    }
    let error_type = match stage {
        "request_validation" => "invalid_request",
        "credential_validation" => "missing_or_invalid_credentials",
        _ if error.is::<serde_json::Error>() => "invalid_response",
        _ if error.is::<std::io::Error>() => "io_error",
        "token_issue" => "token_issue_failed",
        _ => "upstream_lookup_failed",
    };
    (error_type, None)
}

#[rocket::post("/", format = "json", data = "<job>")]
async fn lookup(gateway: &State<Gateway>, job: Json<Lookup>) -> Result<Json<Value>, Status> {
    let provider = match job.provider.as_str() {
        "" => "kb".to_owned(),
        "koreaexim" | "hana" | "korsec" | "kiwoom" => job.provider.clone(),
        _ => "unknown".to_owned(),
    };
    let operation = match job.operation.as_str() {
        "verify" | "kb" | "fx" | "quote" => job.operation.clone(),
        _ => "unknown".to_owned(),
    };
    gateway
        .run(job.into_inner())
        .await
        .map(Json)
        .map_err(|(stage, error)| {
            let (error_type, http_status) = failure_details(stage, &error);
            // 원문 오류에는 요청 URL이나 인증 정보가 포함될 수 있다.
            eprintln!(
                "[integration-api] {}",
                json!({"provider": provider, "operation": operation,
                "stage": stage, "error_type": error_type, "http_status": http_status})
            );
            Status::BadGateway
        })
}

pub async fn serve() -> Result<()> {
    let config = rocket::Config::figment()
        .merge(("address", "127.0.0.1"))
        .merge(("port", 8123))
        .merge(("log_level", "off"));
    rocket::custom(config)
        .manage(Gateway {
            kb: Kb::new(Path::new("/unused")),
            quotes: Mutex::default(),
        })
        .mount("/", rocket::routes![lookup])
        .launch()
        .await
        .map_err(|_| anyhow::anyhow!("연동 조회기 실행 실패"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_api_credentials_are_classified_before_upstream_requests() {
        let gateway = Gateway {
            kb: Kb::new(Path::new("/unused")),
            quotes: Mutex::default(),
        };
        for (provider, operation) in [
            ("", "verify"),
            ("korsec", "quote"),
            ("kiwoom", "verify"),
            ("hana", "fx"),
            ("koreaexim", "fx"),
        ] {
            let (stage, error) = gateway
                .run(Lookup {
                    provider: provider.into(),
                    operation: operation.into(),
                    fields: Fields::new(),
                    input: Value::Null,
                    binding: String::new(),
                })
                .await
                .unwrap_err();
            assert_eq!(stage, "credential_validation", "{provider}/{operation}");
            assert_eq!(
                failure_details(stage, &error),
                ("missing_or_invalid_credentials", None)
            );
        }
    }
}
