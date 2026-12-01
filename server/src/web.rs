//! Rocket 서버: GraphQL API(/api/graphql), REST 쓰기 API(/api/*), MCP Streamable HTTP(/mcp), 정적 파일(/).

use std::io::Cursor;
use std::path::PathBuf;

use async_graphql::http::GraphiQLSource;
use async_graphql_rocket::{GraphQLQuery, GraphQLRequest, GraphQLResponse};
use rocket::data::{Data, ToByteUnit};
use rocket::figment::Figment;
use rocket::form::{Form, FromForm};
use rocket::fs::{FileServer, TempFile};
use rocket::http::{ContentType, Status};
use rocket::request::{self, FromRequest, Outcome, Request};
use rocket::response::{self, Responder, Response, content::RawHtml};
use rocket::{Build, Rocket, State, delete, get, post, routes};
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::io::AsyncReadExt;

use crate::graphql::{self, AppSchema};
use crate::{mcp, model, ops, summary};

#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_database_path")]
    pub database_path: PathBuf,
    #[serde(default = "default_static_dir")]
    pub static_dir: PathBuf,
    #[serde(default)]
    pub mcp_token: Option<String>,
    #[serde(default)]
    pub mcp_allowed_origins: Vec<String>,
}

fn default_database_path() -> PathBuf {
    PathBuf::from("data/portfolio.db")
}

fn default_static_dir() -> PathBuf {
    PathBuf::from("../web/dist")
}

type JsonApiResult = Result<(ContentType, String), (Status, String)>;

async fn read_json_body<T: DeserializeOwned>(data: Data<'_>) -> Result<T, (Status, String)> {
    let body = match data.open(1.mebibytes()).into_string().await {
        Ok(s) if s.is_complete() => s.into_inner(),
        Ok(_) => return Err((Status::PayloadTooLarge, "요청 본문이 너무 큽니다".into())),
        Err(e) => return Err((Status::BadRequest, e.to_string())),
    };
    serde_json::from_str(&body).map_err(|e| (Status::BadRequest, format!("JSON 파싱 실패: {e}")))
}

fn to_json_response(value: &impl serde::Serialize) -> JsonApiResult {
    let json = serde_json::to_string(value).map_err(|e| (Status::InternalServerError, e.to_string()))?;
    Ok((ContentType::JSON, json))
}

// ───────────────────────── GraphQL ─────────────────────────

#[post("/graphql", data = "<request>", format = "application/json")]
async fn graphql_post(schema: &State<AppSchema>, request: GraphQLRequest) -> GraphQLResponse {
    request.execute(schema.inner()).await
}

#[get("/graphql?<query..>")]
async fn graphql_get(schema: &State<AppSchema>, query: GraphQLQuery) -> GraphQLResponse {
    query.execute(schema.inner()).await
}

/// GraphQL IDE (스키마 탐색·쿼리 테스트용)
#[get("/graphiql")]
fn graphiql() -> RawHtml<String> {
    RawHtml(GraphiQLSource::build().endpoint("/api/graphql").finish())
}

/// 프로세스 생존 확인용 (모니터링/컨테이너 health check)
#[get("/health")]
fn health() -> &'static str {
    "ok"
}

// ───────────────────────── 엑셀 임포트 API ─────────────────────────

#[derive(FromForm)]
pub struct ImportUpload<'r> {
    file: TempFile<'r>,
    account_number: Option<String>,
    company: Option<String>,
    dry_run: Option<bool>,
    allow_new_account: Option<bool>,
    valuation_date: Option<String>,
}

#[post("/import-xlsx", data = "<form>")]
async fn import_xlsx_upload(db: &State<DatabaseConnection>, form: Form<ImportUpload<'_>>) -> JsonApiResult {
    let mut bytes = Vec::new();
    let mut file = form
        .file
        .open()
        .await
        .map_err(|e| (Status::BadRequest, format!("파일 열기 실패: {e}")))?;
    file.read_to_end(&mut bytes)
        .await
        .map_err(|e| (Status::BadRequest, format!("파일 읽기 실패: {e}")))?;

    let opts = crate::xlsx_import::ImportOptions {
        account_number: form.account_number.as_deref(),
        company: form.company.as_deref(),
        dry_run: form.dry_run.unwrap_or(false),
        allow_new_account: form.allow_new_account.unwrap_or(true),
        valuation_date: form.valuation_date.as_deref(),
    };
    let res = crate::xlsx_import::import_bytes(db.inner(), bytes, &opts)
        .await
        .map_err(|e| (Status::BadRequest, format!("임포트 실패: {e:#}")))?;

    to_json_response(&res)
}

#[derive(Deserialize)]
struct ImportJsonRequest {
    file_path: String,
    account_number: Option<String>,
    company: Option<String>,
    #[serde(default)]
    dry_run: bool,
    allow_new_account: Option<bool>,
    valuation_date: Option<String>,
}

#[post("/import-xlsx-path", data = "<data>", format = "application/json")]
async fn import_xlsx_json(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let req: ImportJsonRequest = read_json_body(data).await?;
    let opts = crate::xlsx_import::ImportOptions {
        account_number: req.account_number.as_deref(),
        company: req.company.as_deref(),
        dry_run: req.dry_run,
        allow_new_account: req.allow_new_account.unwrap_or(true),
        valuation_date: req.valuation_date.as_deref(),
    };
    let res = crate::xlsx_import::import_file(db.inner(), std::path::Path::new(&req.file_path), &opts)
        .await
        .map_err(|e| (Status::BadRequest, format!("임포트 실패: {e:#}")))?;

    to_json_response(&res)
}

// ───────────────────────── 사실 데이터(원장) REST API ─────────────────────────

#[derive(Deserialize)]
struct IdsRequest {
    ids: Vec<i64>,
}

#[derive(Deserialize)]
struct UpsertAccountsRequest {
    accounts: Vec<ops::AccountInput>,
}

#[post("/accounts", data = "<data>", format = "application/json")]
async fn api_upsert_accounts(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let req: UpsertAccountsRequest = read_json_body(data).await?;
    let ids = ops::upsert_accounts(db.inner(), req.accounts)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    let portfolio = model::load_portfolio(db.inner())
        .await
        .map_err(|e| (Status::InternalServerError, format!("{e:#}")))?;
    let (accounts, _) = summary::account_views(&portfolio);
    let saved: Vec<_> = accounts.into_iter().filter(|v| ids.contains(&v.account.id)).collect();
    to_json_response(&json!({ "saved": saved }))
}

#[delete("/accounts", data = "<data>", format = "application/json")]
async fn api_delete_accounts(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let req: IdsRequest = read_json_body(data).await?;
    let deleted = ops::delete_accounts(db.inner(), &req.ids)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

#[delete("/accounts/<id>")]
async fn api_delete_account_one(db: &State<DatabaseConnection>, id: i64) -> JsonApiResult {
    let deleted = ops::delete_accounts(db.inner(), &[id])
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

#[post("/market-data", data = "<data>", format = "application/json")]
async fn api_update_market_data(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let input: ops::MarketDataInput = read_json_body(data).await?;
    let result = ops::update_market_data(db.inner(), input)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    let portfolio = model::load_portfolio(db.inner())
        .await
        .map_err(|e| (Status::InternalServerError, format!("{e:#}")))?;
    let s = summary::compute(&portfolio);
    to_json_response(&json!({ "result": result, "total_value_krw": s.total_value }))
}

#[derive(Deserialize)]
struct UpsertHoldingsRequest {
    holdings: Vec<ops::HoldingInput>,
}

#[post("/holdings", data = "<data>", format = "application/json")]
async fn api_upsert_holdings(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let req: UpsertHoldingsRequest = read_json_body(data).await?;
    let res = ops::upsert_holdings(db.inner(), req.holdings)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    let portfolio = model::load_portfolio(db.inner())
        .await
        .map_err(|e| (Status::InternalServerError, format!("{e:#}")))?;
    let saved: Vec<_> = summary::holding_views(&portfolio)
        .into_iter()
        .filter(|h| res.ids.contains(&h.id))
        .collect();
    to_json_response(&json!({ "saved": saved, "warnings": res.warnings }))
}

#[delete("/holdings", data = "<data>", format = "application/json")]
async fn api_delete_holdings(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let req: IdsRequest = read_json_body(data).await?;
    let deleted = ops::delete_holdings(db.inner(), &req.ids)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

#[delete("/holdings/<id>")]
async fn api_delete_holding_one(db: &State<DatabaseConnection>, id: i64) -> JsonApiResult {
    let deleted = ops::delete_holdings(db.inner(), &[id])
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

// ───────────────────────── 종목(stocks) · 자산배분 설정 API ─────────────────────────

#[derive(Deserialize)]
struct UpsertStocksRequest {
    stocks: Vec<ops::StockInput>,
}

#[post("/stocks", data = "<data>", format = "application/json")]
async fn api_upsert_stocks(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let req: UpsertStocksRequest = read_json_body(data).await?;
    let res = ops::upsert_stocks(db.inner(), req.stocks)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    let portfolio = model::load_portfolio(db.inner())
        .await
        .map_err(|e| (Status::InternalServerError, format!("{e:#}")))?;
    let saved: Vec<_> = summary::stock_views(&portfolio)
        .into_iter()
        .filter(|s| res.ids.contains(&s.id))
        .collect();
    to_json_response(&json!({ "saved": saved, "warnings": res.warnings }))
}

#[delete("/stocks", data = "<data>", format = "application/json")]
async fn api_delete_stocks(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let req: IdsRequest = read_json_body(data).await?;
    let deleted = ops::delete_stocks(db.inner(), &req.ids)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

#[delete("/stocks/<id>")]
async fn api_delete_stock_one(db: &State<DatabaseConnection>, id: i64) -> JsonApiResult {
    let deleted = ops::delete_stocks(db.inner(), &[id])
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

#[post("/allocation/asset-classes", data = "<data>", format = "application/json")]
async fn save_asset_classes(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let input: ops::SaveAssetClassesInput = read_json_body(data).await?;
    let res = ops::save_asset_classes(db.inner(), input)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&res)
}

#[post("/allocation/sectors", data = "<data>", format = "application/json")]
async fn save_sectors(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let input: ops::SaveSectorsInput = read_json_body(data).await?;
    let res = ops::save_sectors(db.inner(), input)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&res)
}

#[derive(Deserialize)]
struct SaveStocksAllocationRequest {
    stocks: Vec<ops::StockAllocationInput>,
}

#[post("/allocation/stocks", data = "<data>", format = "application/json")]
async fn save_stocks_allocation(db: &State<DatabaseConnection>, data: Data<'_>) -> JsonApiResult {
    let req: SaveStocksAllocationRequest = read_json_body(data).await?;
    let res = ops::update_stock_allocations(db.inner(), req.stocks)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&res)
}

// ───────────────────────── MCP (Streamable HTTP) ─────────────────────────

/// Origin 검증(DNS rebinding 방지)과 선택적 Bearer 토큰 인증
pub struct McpAccess {
    kb_allowed: bool,
}

fn origin_allowed(origin: &str, extra: &[String]) -> bool {
    if extra.iter().any(|o| o.trim_end_matches('/') == origin.trim_end_matches('/')) {
        return true;
    }
    let Some(rest) = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")) else {
        return false;
    };
    let host = if rest.starts_with('[') {
        rest.split(']').next().map(|h| format!("{h}]")).unwrap_or_default()
    } else {
        rest.split([':', '/']).next().unwrap_or_default().to_string()
    };
    matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[rocket::async_trait]
impl<'r> FromRequest<'r> for McpAccess {
    type Error = &'static str;

    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        let Some(cfg) = req.rocket().state::<AppConfig>() else {
            return Outcome::Error((Status::InternalServerError, "config missing"));
        };
        if let Some(origin) = req.headers().get_one("Origin")
            && !origin_allowed(origin, &cfg.mcp_allowed_origins)
        {
            return Outcome::Error((Status::Forbidden, "origin not allowed"));
        }
        if let Some(token) = cfg.mcp_token.as_deref().filter(|t| !t.is_empty()) {
            let provided = req
                .headers()
                .get_one("Authorization")
                .and_then(|h| h.strip_prefix("Bearer "))
                .unwrap_or_default();
            if !constant_time_eq(provided.trim().as_bytes(), token.as_bytes()) {
                return Outcome::Error((Status::Unauthorized, "invalid or missing bearer token"));
            }
        }
        let authenticated = cfg.mcp_token.as_deref().is_some_and(|v| !v.is_empty());
        let local_host = |host: &str| matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1");
        let local_request = req.rocket().config().address.is_loopback()
            && req.remote().is_some_and(|addr| addr.ip().is_loopback())
            && req.host().is_some_and(|host| local_host(host.domain().as_str()))
            && req.headers().get_one("Origin").is_none_or(|origin| {
                reqwest::Url::parse(origin)
                    .ok()
                    .is_some_and(|url| url.host_str().is_some_and(local_host))
            });
        Outcome::Success(McpAccess {
            kb_allowed: authenticated || local_request,
        })
    }
}

struct KbAccess;

#[rocket::async_trait]
impl<'r> FromRequest<'r> for KbAccess {
    type Error = &'static str;
    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        match req.guard::<McpAccess>().await {
            Outcome::Success(access) if access.kb_allowed => Outcome::Success(Self),
            Outcome::Error(error) => Outcome::Error(error),
            _ => Outcome::Error((Status::Forbidden, "KB 연결에는 로컬 접속이나 서버 인증이 필요합니다")),
        }
    }
}

#[get("/integrations/kb")]
async fn kb_status(_access: KbAccess, db: &State<DatabaseConnection>) -> JsonApiResult {
    let status = crate::kb::Kb::status(db)
        .await
        .map_err(|_| (Status::InternalServerError, "KB 연결 상태 조회 실패".into()))?;
    to_json_response(&status)
}

#[post("/integrations/kb", format = "application/json", data = "<data>")]
async fn kb_save(
    _access: KbAccess,
    db: &State<DatabaseConnection>,
    kb: &State<crate::kb::Kb>,
    data: Data<'_>,
) -> JsonApiResult {
    let bytes = data
        .open(4.kibibytes())
        .into_bytes()
        .await
        .map_err(|_| (Status::BadRequest, "본문 읽기 실패".into()))?;
    if !bytes.is_complete() {
        return Err((Status::PayloadTooLarge, "요청 크기 초과".into()));
    }
    let keys =
        serde_json::from_slice(&bytes).map_err(|_| (Status::BadRequest, "App Key와 App Secret을 입력하세요".into()))?;
    let status = kb
        .connect(db, keys)
        .await
        .map_err(|e| (Status::BadRequest, e.to_string()))?;
    to_json_response(&status)
}

#[post("/integrations/kb/test")]
async fn kb_test(_access: KbAccess, db: &State<DatabaseConnection>, kb: &State<crate::kb::Kb>) -> JsonApiResult {
    let status = kb.test(db).await.map_err(|e| (Status::BadRequest, e.to_string()))?;
    to_json_response(&status)
}

#[delete("/integrations/kb")]
async fn kb_disconnect(_access: KbAccess, db: &State<DatabaseConnection>, kb: &State<crate::kb::Kb>) -> JsonApiResult {
    let status = kb
        .disconnect(db)
        .await
        .map_err(|_| (Status::InternalServerError, "KB 연결 해제 실패".into()))?;
    to_json_response(&status)
}

pub enum McpResponse {
    Json(String),
    Accepted,
    Error(Status, String),
}

impl<'r> Responder<'r, 'static> for McpResponse {
    fn respond_to(self, _req: &'r Request<'_>) -> response::Result<'static> {
        match self {
            McpResponse::Json(body) => Response::build()
                .status(Status::Ok)
                .header(ContentType::JSON)
                .sized_body(body.len(), Cursor::new(body))
                .ok(),
            McpResponse::Accepted => Response::build().status(Status::Accepted).ok(),
            McpResponse::Error(status, msg) => Response::build()
                .status(status)
                .header(ContentType::Plain)
                .sized_body(msg.len(), Cursor::new(msg))
                .ok(),
        }
    }
}

#[post("/mcp", data = "<data>")]
async fn mcp_post(
    access: McpAccess,
    kb: &State<crate::kb::Kb>,
    db: &State<DatabaseConnection>,
    data: Data<'_>,
) -> McpResponse {
    let body = match data.open(4.mebibytes()).into_string().await {
        Ok(s) if s.is_complete() => s.into_inner(),
        Ok(_) => return McpResponse::Error(Status::PayloadTooLarge, "request body too large".into()),
        Err(e) => return McpResponse::Error(Status::BadRequest, e.to_string()),
    };
    match mcp::handle_raw(db.inner(), access.kb_allowed.then_some(kb.inner()), &body).await {
        Some(json) => McpResponse::Json(json),
        None => McpResponse::Accepted,
    }
}

/// 서버 → 클라이언트 SSE 스트림은 제공하지 않는다 (스펙상 405 허용).
#[get("/mcp")]
fn mcp_get(_access: McpAccess) -> Status {
    Status::MethodNotAllowed
}

/// 세션을 사용하지 않으므로 세션 종료 요청도 405.
#[delete("/mcp")]
fn mcp_delete(_access: McpAccess) -> Status {
    Status::MethodNotAllowed
}

// ───────────────────────── 조립 ─────────────────────────

#[get("/")]
fn web_missing() -> RawHtml<&'static str> {
    RawHtml(
        "<!doctype html><meta charset=utf-8><title>stock-portfolio</title>\
         <h1>웹 대시보드가 아직 빌드되지 않았습니다</h1>\
         <p>저장소 루트의 <code>web/</code> 에서 <code>npm install &amp;&amp; npm run build</code> 후 서버를 다시 시작하세요.</p>\
         <p>GraphQL: <a href=/api/graphiql>/api/graphiql</a></p>",
    )
}

pub fn build(figment: Figment, config: AppConfig, db: DatabaseConnection) -> Rocket<Build> {
    let static_dir = config.static_dir.clone();
    let rocket = rocket::custom(figment)
        .manage(graphql::build_schema(db.clone()))
        .manage(db)
        .manage(crate::kb::Kb::new(&config.database_path))
        .manage(config)
        .mount(
            "/api",
            routes![
                graphql_post,
                graphql_get,
                graphiql,
                health,
                kb_status,
                kb_save,
                kb_test,
                kb_disconnect,
                import_xlsx_upload,
                import_xlsx_json,
                api_upsert_accounts,
                api_delete_accounts,
                api_delete_account_one,
                api_update_market_data,
                api_upsert_holdings,
                api_delete_holdings,
                api_delete_holding_one,
                api_upsert_stocks,
                api_delete_stocks,
                api_delete_stock_one,
                save_asset_classes,
                save_sectors,
                save_stocks_allocation
            ],
        )
        .mount("/", routes![mcp_post, mcp_get, mcp_delete]);

    if static_dir.join("index.html").is_file() {
        rocket.mount("/", FileServer::from(static_dir))
    } else {
        eprintln!("[web] {} 에 빌드 결과가 없어 안내 페이지를 제공합니다", static_dir.display());
        rocket.mount("/", routes![web_missing])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rocket::local::asynchronous::Client;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn test_client(seed: bool) -> (Client, PathBuf) {
        static CTR: AtomicUsize = AtomicUsize::new(0);
        let n = CTR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("stock_portfolio_web_e2e_{}_{n}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = crate::db::connect(&path).await.expect("임시 DB 열기");
        if seed {
            crate::seed::seed_example(&db, true).await.expect("시드 입력");
        }
        let cfg = AppConfig {
            database_path: path.clone(),
            static_dir: PathBuf::from("../web/dist"),
            mcp_token: None,
            mcp_allowed_origins: Vec::new(),
        };
        let rocket = build(rocket::Config::figment(), cfg, db);
        let client = Client::tracked(rocket).await.expect("Rocket 클라이언트 생성");
        (client, path)
    }

    fn cleanup(path: &PathBuf) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn kb_settings_auth_and_secret_free_status() {
        use rocket::http::Header;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kb.db");
        let (figment, cfg) = crate::load_config(Some(path.clone())).unwrap();
        let db = crate::db::connect(&path).await.unwrap();
        let client = Client::tracked(build(
            figment,
            AppConfig {
                mcp_token: Some("test-admin".into()),
                ..cfg
            },
            db,
        ))
        .await
        .unwrap();
        let auth = || Header::new("Authorization", "Bearer test-admin");
        assert_eq!(
            client.get("/api/integrations/kb").dispatch().await.status(),
            Status::Unauthorized
        );
        let res = client.get("/api/integrations/kb").header(auth()).dispatch().await;
        assert_eq!(res.status(), Status::Ok);
        let value: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert_eq!(value, json!({"configured":false,"verified_at":null}));
        let res = client
            .post("/api/integrations/kb")
            .header(auth())
            .header(ContentType::JSON)
            .body(r#"{"app_key":false,"app_secret":"secret-must-not-echo"}"#)
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::BadRequest);
        assert!(!res.into_string().await.unwrap().contains("secret-must-not-echo"));
        assert_eq!(
            client
                .post("/api/integrations/kb/test")
                .header(auth())
                .dispatch()
                .await
                .status(),
            Status::BadRequest
        );
        assert_eq!(
            client
                .delete("/api/integrations/kb")
                .header(auth())
                .header(Header::new("Origin", "https://other.example"))
                .dispatch()
                .await
                .status(),
            Status::Forbidden
        );
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query_kb","arguments":{"kind":"fx"}}});
        let res = client
            .post("/mcp")
            .header(auth())
            .body(req.to_string())
            .dispatch()
            .await
            .into_string()
            .await
            .unwrap();
        let data: Value = serde_json::from_str(&res).unwrap();
        assert_eq!(data["result"]["isError"], true);
        assert!(res.contains("등록하세요"));
    }

    #[tokio::test]
    async fn allocation_api_and_dashboard_query_end_to_end() {
        let (client, path) = test_client(true).await;

        // 1) GraphQL strategy + summary + stocks + holdings 조회
        let gql = json!({
            "query": "{ strategy { assetClasses { code name targetWeight tolerancePp sortOrder } sectors { id name description targetWeight maxWeight tolerancePp sortOrder } assetClassTargetSum sectorTargetSum } stocks { id name assetClass sector held holdingCount } holdings { id stockId name assetClass sector } }"
        });
        let res = client
            .post("/api/graphql")
            .header(ContentType::JSON)
            .body(gql.to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert!(body.get("errors").is_none(), "GraphQL 오류: {body}");
        assert_eq!(body["data"]["strategy"]["assetClasses"].as_array().unwrap().len(), 4);
        assert_eq!(body["data"]["strategy"]["sectors"].as_array().unwrap().len(), 13);
        assert_eq!(body["data"]["stocks"].as_array().unwrap().len(), 32);

        // 2) 대분류 수정 + 새 대분류(commodity: 현물) 추가
        let ac_payload = json!({
            "upsert": [
                { "code": "equity", "name": "위험자산", "target_weight": 75.0, "tolerance_pp": null, "sort_order": 1 },
                { "code": "cash", "name": "현금", "target_weight": 5.0, "tolerance_pp": null, "sort_order": 2 },
                { "code": "gold", "name": "금", "target_weight": 5.0, "tolerance_pp": null, "sort_order": 3 },
                { "code": "bond", "name": "채권", "target_weight": 10.0, "tolerance_pp": null, "sort_order": 4 },
                { "code": "commodity", "name": "현물", "target_weight": 5.0, "tolerance_pp": 2.0, "sort_order": 5 }
            ],
            "delete": []
        });
        let res = client
            .post("/api/allocation/asset-classes")
            .header(ContentType::JSON)
            .body(ac_payload.to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let ac_res: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert_eq!(ac_res["warnings"].as_array().unwrap().len(), 0);

        // 3) 새 섹터 추가
        let sec_payload = json!({
            "upsert": [
                { "id": null, "name": "Space & Defense", "description": "우주·방산", "target_weight": 5.0, "max_weight": 10.0, "tolerance_pp": null, "sort_order": 14 }
            ],
            "delete_ids": []
        });
        let res = client
            .post("/api/allocation/sectors")
            .header(ContentType::JSON)
            .body(sec_payload.to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let sec_res: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert!(!sec_res["warnings"].as_array().unwrap().is_empty());

        // 4) 종목을 새 섹터로 배정 (사유 필수 검증 + 정상 저장)
        let first_equity_stock_id = body["data"]["stocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["assetClass"] == "equity")
            .unwrap()["id"]
            .as_i64()
            .unwrap();

        let bad_res = client
            .post("/api/allocation/stocks")
            .header(ContentType::JSON)
            .body(json!({ "stocks": [{ "id": first_equity_stock_id, "asset_class": "equity", "sector": "Space & Defense" }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(bad_res.status(), Status::BadRequest);

        let ok_res = client
            .post("/api/allocation/stocks")
            .header(ContentType::JSON)
            .body(json!({ "stocks": [{ "id": first_equity_stock_id, "asset_class": "equity", "sector": "Space & Defense", "sector_change_reason": "테스트 섹터 이동" }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(ok_res.status(), Status::Ok);

        // 5) GraphQL로 변경 결과 확인 (섹터 변경 이력 포함)
        let check_gql = json!({
            "query": "{ summary { assetClasses { code name targetWeight } } sectorChanges(limit: 5) { stockId toSector reason } }"
        });
        let res = client
            .post("/api/graphql")
            .header(ContentType::JSON)
            .body(check_gql.to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let check: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert_eq!(check["data"]["summary"]["assetClasses"].as_array().unwrap().len(), 5);
        assert_eq!(check["data"]["sectorChanges"][0]["stockId"], first_equity_stock_id);
        assert_eq!(check["data"]["sectorChanges"][0]["toSector"], "Space & Defense");
        assert_eq!(check["data"]["sectorChanges"][0]["reason"], "테스트 섹터 이동");

        cleanup(&path);
    }

    #[tokio::test]
    async fn fact_rest_apis_accounts_market_data_holdings_and_stocks_lifecycle() {
        let (client, path) = test_client(false).await;

        // 1) 계좌 등록 (POST /api/accounts)
        let res = client
            .post("/api/accounts")
            .header(ContentType::JSON)
            .body(json!({ "accounts": [{ "company": "미래에셋증권", "account_number": "123-45-678901", "account_type": "isa" }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let acc_body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        let acc_id = acc_body["saved"][0]["id"].as_i64().unwrap();

        // 2) 환율·기준일 등록 (POST /api/market-data)
        let res = client
            .post("/api/market-data")
            .header(ContentType::JSON)
            .body(json!({ "valuation_date": "2026-12-01", "fx_rates": { "USD": 1400.0 } }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);

        // 3) 미보유 모니터링 종목 등록 (POST /api/stocks)
        let res = client
            .post("/api/stocks")
            .header(ContentType::JSON)
            .body(json!({ "stocks": [{ "name": "VOO", "symbol": "VOO", "asset_class": "equity", "target_weight": 10.0 }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let st_body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        let stock_id = st_body["saved"][0]["id"].as_i64().unwrap();
        assert_eq!(st_body["saved"][0]["held"], false);

        // 4) 보유 잔고 등록 (POST /api/holdings)
        let res = client
            .post("/api/holdings")
            .header(ContentType::JSON)
            .body(json!({ "holdings": [{ "stock_id": stock_id, "account_id": acc_id, "currency": "USD", "quantity": 10.0, "price": 500.0 }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let h_body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        let holding_id = h_body["saved"][0]["id"].as_i64().unwrap();
        assert_eq!(h_body["saved"][0]["value_krw"], 7_000_000.0);

        // 5) 시세 재평가 (POST /api/market-data, symbol 기준)
        let res = client
            .post("/api/market-data")
            .header(ContentType::JSON)
            .body(json!({ "prices": [{ "symbol": "VOO", "price": 550.0 }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let md_body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert_eq!(md_body["total_value_krw"], 7_700_000.0);

        // 6) 보유 중일 때는 종목 삭제·계좌 삭제 모두 거부
        let bad_del_stock = client.delete(format!("/api/stocks/{stock_id}")).dispatch().await;
        assert_eq!(bad_del_stock.status(), Status::BadRequest);
        let bad_del_acc = client.delete(format!("/api/accounts/{acc_id}")).dispatch().await;
        assert_eq!(bad_del_acc.status(), Status::BadRequest);

        // 7) 보유 잔고 삭제 (DELETE /api/holdings/<id>) → 계좌 삭제 & 종목 삭제 모두 성공
        let ok_del_h = client.delete(format!("/api/holdings/{holding_id}")).dispatch().await;
        assert_eq!(ok_del_h.status(), Status::Ok);
        let ok_del_acc = client.delete(format!("/api/accounts/{acc_id}")).dispatch().await;
        assert_eq!(ok_del_acc.status(), Status::Ok);
        let ok_del_stock = client.delete(format!("/api/stocks/{stock_id}")).dispatch().await;
        assert_eq!(ok_del_stock.status(), Status::Ok);

        cleanup(&path);
    }

    #[tokio::test]
    async fn web_dashboard_graphql_query_matches_server_schema() {
        let (client, path) = test_client(true).await;
        let api_ts = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../web/src/api.ts"))
            .expect("web/src/api.ts 읽기");
        let start = api_ts.find("const DASHBOARD_QUERY = /* GraphQL */ `").expect("DASHBOARD_QUERY 시작")
            + "const DASHBOARD_QUERY = /* GraphQL */ `".len();
        let end = api_ts[start..].find('`').expect("DASHBOARD_QUERY 끝") + start;
        let query = &api_ts[start..end];

        let res = client
            .post("/api/graphql")
            .header(ContentType::JSON)
            .body(json!({ "query": query, "variables": { "changeLimit": 20 } }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert!(body.get("errors").is_none(), "DASHBOARD_QUERY 스키마 불일치: {body}");
        assert_eq!(body["data"]["summary"]["stockCount"], 32);
        assert_eq!(body["data"]["stocks"].as_array().unwrap().len(), 32);
        assert_eq!(body["data"]["holdings"].as_array().unwrap().len(), 32);

        cleanup(&path);
    }
}
