//! 증권사와 환율 API 전용 내부 조회기. 원장 데이터베이스에 연결하지 않는다.
use super::{Fields, kis, kiwoom, ls, market, toss};
use crate::{
    envelope::PrivateKey,
    kb::Kb,
    web::{bearer, constant_time_eq},
};
use anyhow::{Context, Result, anyhow, ensure};
use ring::digest::{SHA256, digest};
use rocket::{
    Request, State,
    config::TlsConfig,
    data::{Limits, ToByteUnit},
    http::Status,
    request::{FromRequest, Outcome},
    serde::json::Json,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::Mutex;

// 조회 단계와 기존 호출자가 받는 오류를 함께 유지한다.
pub(crate) type ApiLookupResult = Result<Value, (&'static str, anyhow::Error)>;

#[derive(Debug)]
pub(crate) enum ApiErrorKind {
    AccountMismatch,
    UpstreamRejected,
    MissingToken,
    MissingResponseBody,
}

impl ApiErrorKind {
    fn code(&self) -> &'static str {
        match self {
            Self::AccountMismatch => "account_mismatch",
            Self::UpstreamRejected => "upstream_rejected",
            Self::MissingToken => "missing_token",
            Self::MissingResponseBody => "missing_response_body",
        }
    }
}

impl std::fmt::Display for ApiErrorKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::AccountMismatch => "입력한 계좌번호를 증권사 API에서 확인할 수 없습니다",
            _ => self.code(),
        })
    }
}

impl std::error::Error for ApiErrorKind {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    #[serde(rename = "portfolioId")]
    portfolio_id: String,
    provider: String,
    operation: String,
    fields: Fields,
    input: Value,
}

impl Lookup {
    fn open_fields(&mut self, key: &PrivateKey) -> Result<()> {
        let id = self.portfolio_id.parse::<i64>().context("잘못된 원장 ID")?;
        ensure!(
            id >= 0 && id.to_string() == self.portfolio_id,
            "잘못된 원장 ID"
        );
        let allowed: &[_] = match (self.provider.as_str(), self.operation.as_str()) {
            ("", "kb" | "verify")
            | (kis::PROVIDER, "kis")
            | (kiwoom::PROVIDER, "kiwoom")
            | (ls::PROVIDER, ls::PROVIDER) => &["app_key", "app_secret"],
            ("koreaexim" | "hana", "fx") => &["api_key"],
            (toss::PROVIDER, toss::PROVIDER) => toss::KEY_FIELDS,
            _ => return Err(anyhow!("지원하지 않는 조회입니다")),
        };
        ensure!(
            self.fields.len() == allowed.len()
                && allowed.iter().all(|field| self.fields.contains_key(*field)),
            "잘못된 연동 필드"
        );
        for (field, value) in &mut self.fields {
            *value = key.open(id, &self.provider, field, value)?;
        }
        Ok(())
    }
}

struct Gateway {
    kb: Kb,
    kis: kis::Api,
    kiwoom: kiwoom::Api,
    key: PrivateKey,
    token_file: PathBuf,
    in_flight: Mutex<()>,
}

struct WorkerAccess;

#[rocket::async_trait]
impl<'r> FromRequest<'r> for WorkerAccess {
    type Error = ();

    async fn from_request(request: &'r Request<'_>) -> Outcome<Self, Self::Error> {
        let gateway = request.rocket().state::<Gateway>().unwrap();
        let Ok(token) = tokio::fs::read_to_string(&gateway.token_file).await else {
            return Outcome::Error((Status::InternalServerError, ()));
        };
        let token = token.trim();
        if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Outcome::Error((Status::InternalServerError, ()));
        }
        if bearer(request).is_some_and(|given| constant_time_eq(given.as_bytes(), token.as_bytes()))
        {
            Outcome::Success(Self)
        } else {
            Outcome::Error((Status::Unauthorized, ()))
        }
    }
}

impl Gateway {
    async fn run(&self, job: Lookup, binding: &[u8]) -> ApiLookupResult {
        match (job.provider.as_str(), job.operation.as_str()) {
            ("", "kb" | "verify") => {
                let inquiry = if job.operation == "kb" {
                    Some(
                        serde_json::from_value(job.input)
                            .map_err(|e| ("request_validation", e.into()))?,
                    )
                } else {
                    None
                };
                self.kb.lookup(&job.fields, binding, inquiry).await
            }
            (kis::PROVIDER, "kis") => {
                let inquiry = serde_json::from_value(job.input)
                    .map_err(|error| ("request_validation", error.into()))?;
                self.kis
                    .lookup(&job.fields, inquiry)
                    .await
                    .map_err(|error| ("kis_lookup", error))
            }
            (kiwoom::PROVIDER, "kiwoom") => {
                let inquiry = serde_json::from_value(job.input)
                    .map_err(|error| ("request_validation", error.into()))?;
                self.kiwoom
                    .lookup(&job.fields, inquiry)
                    .await
                    .map_err(|error| ("kiwoom_lookup", error))
            }
            (toss::PROVIDER, toss::PROVIDER) => {
                let inquiry = serde_json::from_value(job.input)
                    .map_err(|error| ("request_validation", error.into()))?;
                toss::lookup(&job.fields, inquiry)
                    .await
                    .map_err(|error| ("toss_lookup", error))
            }
            (ls::PROVIDER, ls::PROVIDER) => {
                let inquiry = serde_json::from_value(job.input)
                    .map_err(|error| ("request_validation", error.into()))?;
                ls::lookup(&job.fields, inquiry)
                    .await
                    .map_err(|error| ("ls_lookup", error))
            }
            ("koreaexim" | "hana", "fx") => market::rates(&job.provider, &job.fields)
                .await
                .map(|rates| json!(rates))
                .map_err(|e| ("fx_lookup", e)),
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

#[rocket::post("/integration", format = "json", data = "<job>")]
async fn lookup(
    _access: WorkerAccess,
    gateway: &State<Gateway>,
    job: Json<Lookup>,
) -> Result<Json<Value>, Status> {
    let mut job = job.into_inner();
    let binding = serde_json::to_vec(&(&job.portfolio_id, &job.provider, &job.fields))
        .map_err(|_| Status::BadRequest)?;
    let binding = digest(&SHA256, &binding);
    if job.open_fields(&gateway.key).is_err() {
        eprintln!("[integration-api] 잘못된 조회 요청 또는 자격증명");
        return Err(Status::BadRequest);
    }
    let _slot = gateway
        .in_flight
        .try_lock()
        .map_err(|_| Status::ServiceUnavailable)?;
    let provider = if job.provider.is_empty() {
        "kb".to_owned()
    } else {
        job.provider.clone()
    };
    let operation = job.operation.clone();
    gateway
        .run(job, binding.as_ref())
        .await
        .map(Json)
        .map_err(|(stage, error)| {
            let (error_type, http_status) = failure_details(stage, &error);
            // 오류 원문에는 요청 URL이나 인증 정보가 포함될 수 있다.
            eprintln!(
                "[integration-api] {}",
                json!({"provider": provider, "operation": operation,
                   "stage": stage, "error_type": error_type, "http_status": http_status})
            );
            if matches!(
                error.downcast_ref::<ApiErrorKind>(),
                Some(ApiErrorKind::AccountMismatch)
            ) {
                Status::Conflict
            } else {
                Status::BadGateway
            }
        })
}

#[rocket::get("/health")]
fn health() -> &'static str {
    "ok"
}

pub async fn serve() -> Result<()> {
    let key = PrivateKey::load()?;
    let token_file = std::env::var_os("WORKER_TOKEN_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/run/stock-auth/token".into());
    let cert = std::env::var_os("WORKER_TLS_CERT_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/run/stock-tls/tls.crt".into());
    let tls_key = std::env::var_os("WORKER_TLS_KEY_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/run/stock-tls/tls.key".into());
    let initial_cert = std::fs::read(&cert).context("연동 워커 TLS 인증서를 읽을 수 없습니다")?;
    let config = rocket::Config::figment()
        .merge(("address", "0.0.0.0"))
        .merge(("port", 8443))
        .merge(("tls", TlsConfig::from_paths(&cert, tls_key)))
        .merge(("limits", Limits::new().limit("json", 16.kibibytes())))
        .merge(("log_level", "off"));
    let rocket = rocket::custom(config)
        .manage(Gateway {
            kb: Kb::new(Path::new("/unused")),
            kis: kis::Api::new(),
            kiwoom: kiwoom::Api::new(),
            key,
            token_file,
            in_flight: Mutex::default(),
        })
        .mount("/", rocket::routes![lookup, health])
        .ignite()
        .await
        .map_err(|_| anyhow!("연동 조회기 초기화 실패"))?;
    let mut shutdown = rocket.shutdown();
    let reload = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                _ = &mut shutdown => break,
                _ = tick.tick() => {
                    // 새 인증서는 컨테이너 재시작 시 TLS 리스너에 적용된다.
                    if tokio::fs::read(&cert).await.is_ok_and(|new| new != initial_cert) {
                        shutdown.notify();
                        break;
                    }
                }
            }
        }
    });
    let result = rocket.launch().await;
    reload.abort();
    result.map_err(|_| anyhow!("연동 조회기 실행 실패"))?;
    Ok(())
}
