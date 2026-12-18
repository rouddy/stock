//! KB 개인 Open API. 워커 모드에서는 봉인된 키를 전달하고 허용된 조회 TR만 호출한다.
use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, RequestBuilder, StatusCode};
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::{
    envelope,
    integrations::{ApiErrorKind, ApiLookupResult, Fields, worker},
    portfolio_db::PortfolioDb,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Write,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    app_key: String,
    app_secret: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectInput {
    app_key: Option<String>,
    app_secret: Option<String>,
}

struct Session {
    sealed: Vec<u8>,
    token: String,
    until: Instant,
}

pub struct Kb {
    client: Client,
    key_path: PathBuf,
    base: String,
    session: Mutex<Option<Session>>,
}

pub fn http_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("stock-portfolio/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("HTTPS 클라이언트 초기화")
}

pub async fn limited_body(mut response: reqwest::Response, max: usize) -> Result<Vec<u8>> {
    response.error_for_status_ref()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(bytes.len() + chunk.len() <= max, "외부 응답 제한을 초과했습니다");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new().fill(&mut bytes).map_err(|_| anyhow!("난수 생성 실패"))?;
    Ok(bytes)
}

fn request_header() -> Value {
    if let Ok(interfaces) = getifs::default_interfaces() {
        for interface in interfaces.ipv4() {
            if let Some(mac) = interface.mac_addr()
                && let Ok(addresses) = interface.ipv4_addrs_by_filter(|ip| !ip.is_link_local())
                && let Some(address) = addresses.first()
            {
                return json!({"ipAddr": address.addr().to_string(), "macAddr": mac.to_string()});
            }
        }
    }
    // 기본 경로에서 주소를 가져올 수 없는 환경은 KB 샘플 전문의 값을 사용한다.
    json!({"ipAddr": Ipv4Addr::LOCALHOST.to_string(), "macAddr": "00:00:00:00:00:00"})
}

impl Kb {
    pub fn new(db_path: &Path) -> Self {
        let mut kb = Self::legacy(db_path);
        if envelope::enabled() {
            kb.key_path.set_extension("metadata-key");
        }
        kb
    }

    pub(crate) fn legacy(db_path: &Path) -> Self {
        let mut path = db_path.canonicalize().unwrap_or_else(|_| db_path.to_owned()).into_os_string();
        path.push(".kb-key");
        Self {
            client: http_client(),
            key_path: path.into(),
            base: "https://developer.kbsec.com:32484".into(),
            session: Mutex::new(None),
        }
    }

    fn key(&self, create: bool) -> Result<aead::LessSafeKey> {
        if create && !self.key_path.exists() {
            let parent = self.key_path.parent().context("키 파일 경로 오류")?;
            std::fs::create_dir_all(parent)?;
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            tmp.write_all(&random::<32>()?)?;
            tmp.as_file().sync_all()?;
            if let Err(err) = tmp.persist_noclobber(&self.key_path)
                && err.error.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(err.error.into());
            }
        }
        let bytes = std::fs::read(&self.key_path).context("KB 연결 보호 키 파일을 읽을 수 없습니다")?;
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, &bytes).map_err(|_| anyhow!("보호 키 파일 오류"))?;
        Ok(aead::LessSafeKey::new(key))
    }

    pub fn seal(&self, value: &impl Serialize, purpose: &str) -> Result<Vec<u8>> {
        let nonce = random::<12>()?;
        let mut payload = serde_json::to_vec(value)?;
        self.key(true)?
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(purpose.as_bytes()), &mut payload,
            )
            .map_err(|_| anyhow!("자격증명 보호 실패"))?;
        Ok([nonce.as_slice(), &payload].concat())
    }

    pub fn unseal<T: serde::de::DeserializeOwned>(&self, sealed: &[u8], purpose: &str) -> Result<T> {
        let (nonce, payload) = sealed.split_at_checked(12).context("연결 정보 오류")?;
        let mut bytes = payload.to_vec();
        let clear = self.key(false)?
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| anyhow!("키 형식 오류"))?,
                aead::Aad::from(purpose.as_bytes()), &mut bytes,
            )
            .map_err(|_| anyhow!("키 복호화 실패. 설정에서 다시 연결하세요"))?;
        Ok(serde_json::from_slice(clear)?)
    }

    async fn sealed_credentials(db: &PortfolioDb) -> Result<Option<Vec<u8>>> {
        let row = db.conn.query_one_raw(db.statement("SELECT sealed FROM portfolio_kb_connection WHERE portfolio_id=?")).await?;
        Ok(row.map(|row| row.try_get_by_index(0)).transpose()?)
    }

    pub fn binding(sealed: &[u8]) -> String {
        use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
        use ring::digest::{SHA256, digest};

        STANDARD_NO_PAD.encode(digest(&SHA256, sealed))
    }

    pub async fn connection_binding(&self, db: &PortfolioDb) -> Result<Option<String>> {
        Ok(Self::sealed_credentials(db).await?.map(|sealed| Self::binding(&sealed)))
    }

    pub async fn status(db: &PortfolioDb) -> Result<Value> {
        let row = db.conn
            .query_one_raw(db.statement("SELECT verified_at FROM portfolio_kb_connection WHERE portfolio_id=?"))
            .await?;
        let last = row.map(|row| row.try_get_by_index::<String>(0)).transpose()?;
        Ok(json!({"configured":last.is_some(),"verified_at":last}))
    }

    pub async fn test(&self, db: &PortfolioDb) -> Result<Value> {
        let sealed = Self::sealed_credentials(db)
            .await?
            .context("먼저 KB 키를 등록하세요")?;
        self.query(
            db,
            Inquiry {
                kind: "fx".into(),
                symbol: None,
                exchange: None,
                next_key: None,
            },
        )
        .await?;
        let at = crate::ops::now();
        let updated = db.conn
            .execute_raw(Statement::from_sql_and_values(
                db.conn.get_database_backend(),
                "UPDATE portfolio_kb_connection SET verified_at=? WHERE portfolio_id=? AND sealed=?",
                [at.clone().into(), db.id.into(), sealed.into()],
            ))
            .await?;
        ensure!(updated.rows_affected() == 1, "연결 정보가 변경되었습니다. 다시 테스트하세요");
        Ok(json!({"configured":true,"verified_at":at}))
    }

    pub async fn disconnect(&self, db: &PortfolioDb) -> Result<Value> {
        let mut session = self.session.lock().await;
        db.conn.execute_raw(db.statement("DELETE FROM portfolio_kb_connection WHERE portfolio_id=?")).await?;
        *session = None;
        Ok(json!({"configured":false,"verified_at":null}))
    }

    async fn response(request: RequestBuilder) -> Result<Value> {
        let response = request.send().await.context("KB증권 연결 실패 (네트워크와 국내 IP 확인)")?;
        let bytes = limited_body(response, 8 * 1024 * 1024).await?;
        let data: Value = serde_json::from_slice(&bytes).context("KB 응답 형식 오류")?;
        let header = &data["dataHeader"];
        if let Some(code) = header.get("resultCode") {
            ensure!(
                code == "200" || code.as_u64() == Some(200),
                anyhow!(ApiErrorKind::UpstreamRejected)
                    .context("KB 요청이 거절되었습니다. 키·서비스 권한을 확인하세요")
            );
        }
        // 조회 완료 응답은 processFlag가 A여도 업무 메시지 코드(예: 0024)를 포함한다.
        let processed = match header["processFlag"].as_str() {
            Some(flag) => flag == "A",
            None => header["processCode"]
                .as_str()
                .is_none_or(|code| code.chars().all(|c| c == '0')),
        };
        ensure!(
            processed,
            anyhow!(ApiErrorKind::UpstreamRejected)
                .context("KB 업무 처리 실패. 권한과 조회 조건을 확인하세요")
        );
        data.get("dataBody")
            .filter(|v| !v.is_null())
            .cloned()
            .ok_or(ApiErrorKind::MissingResponseBody)
            .context("KB 응답에 dataBody가 없습니다")
    }

    fn post(&self, path: &str, body: Value) -> RequestBuilder {
        self.client.post(format!("{}{path}", self.base)).json(&json!({
            "dataHeader":request_header(), "dataBody":body
        }))
    }

    async fn issue(&self, keys: &Credentials, sealed: Vec<u8>) -> Result<Session> {
        let body = Self::response(self.post(
            "/oauth2/token",
            json!({
                "grantType":"client_credentials","appKey":keys.app_key,"appSecret":keys.app_secret
            }),
        ))
        .await?;
        let token = body["access_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(ApiErrorKind::MissingToken)
            .context("KB 토큰 발급 실패")?;
        let ttl = body["expires_in"]
            .as_u64()
            .or_else(|| body["expires_in"].as_str()?.parse().ok())
            .unwrap_or(60);
        Ok(Session {
            sealed,
            token: token.to_owned(),
            until: Instant::now() + Duration::from_secs(ttl.min(86400).saturating_sub(30)),
        })
    }

    pub async fn connect(&self, db: &PortfolioDb, input: ConnectInput) -> Result<Value> {
        let mut session = self.session.lock().await;
        ensure!(input.app_key.is_some() || input.app_secret.is_some(), "App Key와 App Secret을 입력하세요");
        let mut fields = if input.app_key.is_none() || input.app_secret.is_none() {
            let stored = Self::sealed_credentials(db).await?.context("App Key와 App Secret을 입력하세요")?;
            self.unpack(db.id, "", &stored)?
        } else { Fields::new() };
        for (name, value) in [("app_key",input.app_key),("app_secret",input.app_secret)] {
            if let Some(value)=value {
                ensure!(!value.is_empty() && value.len() <= 512 && value.bytes().all(|b| b.is_ascii_graphic()),
                    "App Key와 App Secret을 확인하세요");
                fields.insert(name.into(),envelope::protect(db.id,"",name,value)?);
            }
        }
        let sealed = self.pack(db.id,"",&fields)?;
        let verified = if envelope::enabled() {
            worker::api(db.id,"",&fields,"verify",Value::Null).await?;
            None
        } else {
            let keys = serde_json::from_value(json!(fields))?;
            Some(self.issue(&keys, sealed.clone()).await?)
        };
        let at = crate::ops::now();
        let upsert = if db.conn.get_database_backend() == DbBackend::MySql {
            "INSERT INTO portfolio_kb_connection (portfolio_id,sealed,verified_at) VALUES (?,?,?)
             ON DUPLICATE KEY UPDATE sealed=VALUES(sealed),verified_at=VALUES(verified_at)"
        } else {
            "INSERT INTO portfolio_kb_connection (portfolio_id,sealed,verified_at) VALUES (?,?,?)
             ON CONFLICT(portfolio_id) DO UPDATE SET sealed=excluded.sealed,verified_at=excluded.verified_at"
        };
        db.conn.execute_raw(Statement::from_sql_and_values(db.conn.get_database_backend(), upsert,
            [db.id.into(), sealed.into(), at.clone().into()])).await?;
        *session = verified;
        Ok(json!({"configured":true,"verified_at":at}))
    }

    async fn auth(&self, keys: &Credentials, sealed: &[u8], rejected: Option<&str>) -> Result<(String, String)> {
        let mut session = self.session.lock().await;
        if let Some(cached) = &*session
            && cached.sealed == sealed
            && cached.until > Instant::now()
            && rejected != Some(cached.token.as_str())
        {
            return Ok((keys.app_key.clone(), cached.token.clone()));
        }
        let fresh = self.issue(keys, sealed.to_vec()).await?;
        let token = fresh.token.clone();
        *session = Some(fresh);
        Ok((keys.app_key.clone(), token))
    }

    pub async fn query(&self, db: &PortfolioDb, query: Inquiry) -> Result<Value> {
        let sealed = Self::sealed_credentials(db).await?.context("설정 → 연동에서 App Key와 App Secret을 등록하세요")?;
        let fields=self.unpack(db.id,"",&sealed)?;
        if envelope::enabled() {
            return worker::api(db.id,"",&fields,"kb",json!(query)).await;
        }
        self.lookup(&fields, &sealed, Some(query))
            .await
            .map_err(|(_, error)| error)
    }

    pub(crate) async fn lookup(&self, fields: &Fields, sealed: &[u8], query: Option<Inquiry>) -> ApiLookupResult {
        let keys: Credentials = serde_json::from_value(json!(fields))
            .map_err(|e| ("credential_validation", e.into()))?;
        let Some(query) = query else {
            *self.session.lock().await = Some(
                self.issue(&keys, sealed.to_vec()).await.map_err(|e| ("token_issue", e))?,
            );
            return Ok(Value::Null);
        };
        let (tr, body) = query.request().map_err(|e| ("request_validation", e))?;
        let (mut key, mut token) = self.auth(&keys, sealed, None).await.map_err(|e| ("token_issue", e))?;
        let request = |key: &str, token: &str| {
            self.post(&format!("/api/v1/{tr}"), body.clone())
                .header("appKey", key)
                .bearer_auth(token)
        };
        let mut result = Self::response(request(&key, &token)).await;
        if result
            .as_ref()
            .err()
            .and_then(|e| e.downcast_ref::<reqwest::Error>())
            .and_then(|e| e.status())
            == Some(StatusCode::UNAUTHORIZED)
        {
            (key, token) = self.auth(&keys, sealed, Some(&token)).await.map_err(|e| ("token_issue", e))?;
            result = Self::response(request(&key, &token)).await;
        }
        let data = result.map_err(|e| ("kb_lookup", e))?;
        Ok(json!({"source":"KB증권","tr":tr,"retrieved_at":chrono::Utc::now().to_rfc3339(),"data":data}))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Inquiry {
    pub kind: String,
    pub symbol: Option<String>,
    pub exchange: Option<String>,
    pub next_key: Option<String>,
}

impl Inquiry {
    fn request(&self) -> Result<(&'static str, Value)> {
        let symbol = self.symbol.as_deref().unwrap_or("").trim().to_ascii_uppercase();
        let exchange = self.exchange.as_deref().unwrap_or("KRX");
        let cursor = self.next_key.as_deref().unwrap_or("");
        ensure!(cursor.len() <= 512, "next_key가 너무 깁니다");
        match self.kind.as_str() {
            "company" | "quote" => {
                if exchange == "KRX" {
                    let code = symbol
                        .strip_suffix(".KS")
                        .or_else(|| symbol.strip_suffix(".KQ"))
                        .unwrap_or(&symbol);
                    ensure!(
                        code.len() == 6 && code.bytes().all(|b| b.is_ascii_alphanumeric()),
                        "국내 종목코드 6자리를 입력하세요"
                    );
                    if self.kind == "company" {
                        Ok(("ivm10050", json!({"is_cd":code})))
                    } else {
                        Ok(("ivu10140", json!({"excg_clsf":"0","shrt_cd":code})))
                    }
                } else {
                    ensure!(
                        self.kind == "quote"
                            && ["NAS", "NYS", "AMX", "HKS", "SHS", "SZS", "TSE", "HSX", "HNX"].contains(&exchange),
                        "해외 거래소는 현재가 조회만 지원합니다"
                    );
                    ensure!(
                        !symbol.is_empty()
                            && symbol.len() <= 24
                            && symbol.bytes().all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c)),
                        "해외 종목코드를 확인하세요"
                    );
                    Ok(("gss10030", json!({"krx_cd":exchange,"is_cd":symbol})))
                }
            }
            "candidates" => Ok((
                "ivu10210",
                json!({"excg_clsf":"0","mkt_clsf":"1","thdy_bdy_clsf":"1","inq_cnt":"30","srt_clsf":"1"}),
            )),
            "fx" => Ok(("iva60190", json!({}))),
            "domestic_balance" => Ok(("ssqm1801", json!({"inq_clsf":"6","mkt_tm_ccd":"1","nxt_key":cursor}))),
            "overseas_balance" => Ok((
                "spqm2226",
                json!({"std_crncy_f":"1","cn_f":if cursor.is_empty() {"0"} else {"1"},"nxt_key":cursor}),
            )),
            _ => bail!("지원하지 않는 KB 조회 종류입니다"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    // 가짜 KB 서버에서 실제 OAuth·TR HTTP 요청을 확인한다. 운영망으로 연결하지 않는다.
    #[tokio::test]
    async fn token_cache_rotation_and_cross_process_storage() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let expected = [
                "/oauth2/token",
                "/api/v1/ivu10140",
                "/oauth2/token",
                "/api/v1/iva60190",
                "/oauth2/token",
                "/api/v1/ivm10050",
                "/api/v1/gss10030",
                "/oauth2/token",
            ];
            for (i, path) in expected.into_iter().enumerate() {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                assert!(line.starts_with(&format!("POST {path} ")));
                let mut length = None;
                let mut headers = String::new();
                loop {
                    line.clear();
                    reader.read_line(&mut line).await.unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    let lower = line.to_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        length = v.trim().parse::<usize>().ok()
                    }
                    headers.push_str(&lower);
                }
                let mut bytes = vec![0; length.unwrap()];
                reader.read_exact(&mut bytes).await.unwrap();
                let req: Value = serde_json::from_slice(&bytes).unwrap();
                assert!(req["dataHeader"]["ipAddr"].as_str().unwrap().parse::<Ipv4Addr>().is_ok());
                assert!(req["dataHeader"]["macAddr"].as_str().unwrap().parse::<getifs::MacAddr>().is_ok());
                let body = &req["dataBody"];
                let reply=if i==2{
                    assert_eq!(body["appKey"],"fixture-app");
                    assert_eq!(body["appSecret"],"incorrect");
                    json!({"dataHeader":{"resultCode":"403"},"dataBody":{}})
                }else if path=="/oauth2/token"{
                    assert_eq!(body["appSecret"],"fixture-secreT");
                    assert_eq!(body["grantType"],"client_credentials");
                    json!({"dataHeader":{"resultCode":"200","processFlag":"A","processCode":"0000"},"dataBody":{"access_token":"fixture-token","expires_in":3600}})
                }else{
                    assert!(headers.contains("authorization: bearer fixture-token") && headers.contains("appkey: fixture-app"));
                    assert!(body.get("appSecret").is_none());
                    if i==1{assert_eq!(body["shrt_cd"],"005930")}
                    let header = match path {
                        "/api/v1/ivm10050" => json!({"resultCode":"200","processCode":"0000"}),
                        "/api/v1/gss10030" => json!({"resultCode":"200","processFlag":"B","processCode":"0000"}),
                        _ => json!({"resultCode":"200","processFlag":"A","processCode":"0024"}),
                    };
                    json!({"dataHeader":header,"dataBody":{"sample":true}})
                }.to_string();
                stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",reply.len(),reply).as_bytes()).await.unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portfolio.db");
        let db = crate::db::connect(&path).await.unwrap();
        let mut kb = Kb::new(&path);
        kb.base = base.clone();
        let keys = |secret: &str| ConnectInput {
            app_key: Some("fixture-app".into()),
            app_secret: Some(secret.into()),
        };
        let secret_only = |secret: &str| ConnectInput {
            app_key: None,
            app_secret: Some(secret.into()),
        };
        assert_eq!(kb.connect(&db, keys("fixture-secreT")).await.unwrap()["configured"], true);
        let sealed: Vec<u8> = db.conn
            .query_one_raw(db.statement("SELECT sealed FROM portfolio_kb_connection WHERE portfolio_id=?"))
            .await
            .unwrap()
            .unwrap()
            .try_get_by_index(0)
            .unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("fixture"));
        let quote = || serde_json::from_value(json!({"kind":"quote","symbol":"005930.KS"})).unwrap();
        assert_eq!(kb.query(&db, quote()).await.unwrap()["data"]["sample"], true);
        assert!(kb.connect(&db, secret_only("incorrect")).await.is_err());
        assert_eq!(kb.test(&db).await.unwrap()["configured"], true);
        let mut stdio = Kb::new(&path);
        stdio.base = base;
        let company = serde_json::from_value(json!({"kind":"company","symbol":"005930"})).unwrap();
        assert!(stdio.query(&db, company).await.is_ok());
        let overseas = serde_json::from_value(json!({"kind":"quote","symbol":"AAPL","exchange":"NAS"})).unwrap();
        let error = stdio.query(&db, overseas).await.unwrap_err();
        assert!(error.to_string().contains("KB 업무 처리 실패"));
        assert!(matches!(error.downcast_ref(), Some(ApiErrorKind::UpstreamRejected)));
        assert_eq!(kb.connect(&db, secret_only("fixture-secreT")).await.unwrap()["configured"], true);
        kb.disconnect(&db).await.unwrap();
        assert!(stdio.query(&db, quote()).await.is_err());
        server.await.unwrap();
    }
}
