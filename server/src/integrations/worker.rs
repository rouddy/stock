//! 원장 반영 전 증권사 스냅샷만 내부 워커에서 조회한다.
use std::{env, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Certificate, Client, StatusCode, Url, redirect::Policy};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::Fields;
use crate::kb::limited_body;

// 여러 원장의 예약이 같은 시각에 시작되더라도 워커에는 한 건씩 보낸다.
static WORKER_QUEUE: Mutex<()> = Mutex::const_new(());

pub(super) async fn holdings(
    portfolio_id: i64,
    provider: &str,
    version: Option<&str>,
    environment: &Fields,
) -> Result<Option<Value>> {
    let base = match env::var("STOCK_BROKER_WORKER_URL") {
        Ok(base) => base,
        Err(env::VarError::NotPresent) => return Ok(None),
        Err(_) => bail!("증권사 워커 주소의 형식이 올바르지 않습니다"),
    };
    let mut url = Url::parse(&base)
        .ok()
        .context("증권사 워커 주소가 올바르지 않습니다")?;
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "증권사 워커 주소는 HTTPS 서비스의 기본 주소여야 합니다"
    );
    url.set_path("/holdings");

    let _slot = WORKER_QUEUE.lock().await;
    let ca_path =
        env::var_os("STOCK_BROKER_WORKER_CA_FILE").context("증권사 워커 CA 파일을 설정하세요")?;
    let token_path = env::var_os("STOCK_BROKER_WORKER_TOKEN_FILE")
        .context("증권사 워커 토큰 파일을 설정하세요")?;
    let ca = tokio::fs::read(ca_path)
        .await
        .context("증권사 워커 CA를 읽을 수 없습니다")?;
    let token = tokio::fs::read_to_string(token_path)
        .await
        .context("증권사 워커 토큰을 읽을 수 없습니다")?;
    let token = token.trim();
    ensure!(
        token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "증권사 워커 토큰의 형식이 올바르지 않습니다"
    );
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(Policy::none())
        .tls_built_in_root_certs(false)
        .add_root_certificate(
            Certificate::from_pem(&ca).context("증권사 워커 CA가 올바르지 않습니다")?,
        )
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(195))
        .build()
        .context("증권사 워커 연결을 초기화할 수 없습니다")?;

    let response = client
        .post(url)
        .bearer_auth(token)
        .json(&json!({
            "portfolioId": portfolio_id.to_string(),
            "brokerId": provider,
            "credentialVersion": version,
            "environment": environment,
        }))
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                anyhow::anyhow!("증권사 보유종목 조회 시간이 초과되었습니다")
            } else {
                anyhow::anyhow!("증권사 워커에 연결할 수 없습니다")
            }
        })?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED => bail!("증권사 워커 인증에 실패했습니다"),
        StatusCode::SERVICE_UNAVAILABLE => bail!("증권사 워커에서 다른 조회를 처리 중입니다"),
        StatusCode::GATEWAY_TIMEOUT => bail!("증권사 보유종목 조회 시간이 초과되었습니다"),
        StatusCode::BAD_GATEWAY => {
            bail!("보유종목 조회에 실패했습니다. 증권사 인증과 조회 권한을 확인하세요")
        }
        _ => bail!("증권사 워커가 조회를 처리할 수 없습니다"),
    }
    let body = limited_body(response, 16 * 1024 * 1024)
        .await
        .context("증권사 워커 응답을 읽을 수 없습니다")?;
    let data: Value =
        serde_json::from_slice(&body).context("증권사 워커 응답 형식이 올바르지 않습니다")?;
    ensure!(
        data["brokerId"] == provider,
        "MCP 응답의 증권사가 일치하지 않습니다"
    );
    Ok(Some(data))
}
