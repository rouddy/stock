//! Rocket 서버: GraphQL API(/api/graphql), REST 쓰기 API(/api/*), MCP Streamable HTTP(/mcp), 정적 파일(/).

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;

use async_graphql::http::GraphiQLSource;
use async_graphql_rocket::{GraphQLQuery, GraphQLRequest, GraphQLResponse};
use rocket::data::{Data, ToByteUnit};
use rocket::figment::Figment;
use rocket::form::{Form, FromForm};
use rocket::fs::{FileServer, TempFile};
use rocket::http::{ContentType, Method, Status};
use rocket::request::{self, FromRequest, Outcome, Request};
use rocket::response::{self, Responder, Response, content::RawHtml};
use rocket::{Build, Rocket, State, delete, get, post, routes};
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::io::AsyncReadExt;

use crate::graphql::{self, AppSchema};
use crate::{
    auth,
    family::{Portfolios, Scope},
    integrations, mcp, mcp_auth_log, mcp_oauth, ops, research, summary,
};

mod stock_admin;

#[derive(Clone, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_database_path")]
    pub database_path: crate::db::DatabaseTarget,
    #[serde(default = "default_mysql_key_dir")]
    pub mysql_key_dir: PathBuf,
    #[serde(default = "default_static_dir")]
    pub static_dir: PathBuf,
    #[serde(default)]
    pub xlsx_path_import_token: Option<String>,
    #[serde(default)]
    pub google_client_id: String,
    #[serde(default)]
    pub google_client_secret: String,
    #[serde(default = "default_public_url")]
    pub public_url: String,
    #[serde(default)]
    pub legacy_owner_email: Option<String>,
    #[serde(default)]
    pub system_admin_email: Option<String>,
    #[serde(default)]
    pub mcp_allowed_origins: Vec<String>,
    #[serde(default)]
    pub mcp_oauth_redirect_uris: Vec<String>,
    #[serde(default)]
    pub mcp_oauth_allow_dynamic_redirects: bool,
}

fn default_public_url() -> String {
    "http://localhost:8000".into()
}

fn default_mysql_key_dir() -> PathBuf {
    "data".into()
}

fn default_database_path() -> crate::db::DatabaseTarget {
    crate::db::DatabaseTarget::Sqlite("data/portfolio.db".into())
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
async fn graphql_post(
    schema: &State<AppSchema>,
    scope: Scope,
    request: GraphQLRequest,
) -> Result<GraphQLResponse, auth::HttpError> {
    let portfolio = scope.portfolio().await.map_err(auth::internal)?;
    Ok(GraphQLRequest(request.0.data(portfolio).data(scope.store.db.clone()))
        .execute(schema.inner())
        .await)
}

#[get("/graphql?<query..>")]
async fn graphql_get(
    schema: &State<AppSchema>,
    scope: Scope,
    query: GraphQLQuery,
) -> Result<GraphQLResponse, auth::HttpError> {
    graphql_post(schema, scope, query.into()).await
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
    preview_id: Option<String>,
    account_number: Option<String>,
    company: Option<String>,
    dry_run: Option<bool>,
    allow_new_account: Option<bool>,
    valuation_date: Option<String>,
    fx_rates: Option<String>,
}

#[post("/import-xlsx", data = "<form>")]
async fn import_xlsx_upload(
    db: Scope,
    form: Form<ImportUpload<'_>>,
) -> Result<(Status, (ContentType, String)), (Status, String)> {
    let uploaded_at = chrono::Utc::now();
    let mut bytes = Vec::new();
    let mut file = form
        .file
        .open()
        .await
        .map_err(|e| (Status::BadRequest, format!("파일 열기 실패: {e}")))?;
    file.read_to_end(&mut bytes)
        .await
        .map_err(|e| (Status::BadRequest, format!("파일 읽기 실패: {e}")))?;

    let fx_rates = form
        .fx_rates
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|e| (Status::BadRequest, format!("환율 입력 형식 오류: {e}")))?;
    let opts = crate::xlsx_import::ImportOptions {
        preview_id: form.preview_id.as_deref(),
        account_number: form.account_number.as_deref(),
        company: form.company.as_deref(),
        dry_run: form.dry_run.unwrap_or(false),
        allow_new_account: form.allow_new_account.unwrap_or(true),
        valuation_date: form.valuation_date.as_deref(),
        fx_rates: fx_rates.as_ref(),
    };
    // Rocket의 간소화된 이름은 첫 점 앞까지만 남긴다. 원래 이름에서 날짜와 확장자를 확인한다.
    let file_name = form.file.raw_name().map(|name| name.dangerous_unsafe_unsanitized_raw().as_str());
    match crate::xlsx_import::import_bytes(db.inner(), bytes, file_name, uploaded_at, &opts).await {
        Ok(result) => Ok((Status::Ok, to_json_response(&result)?)),
        Err(err) => {
            if err.is::<crate::xlsx_import::StalePreview>() {
                return Err((Status::Conflict, err.to_string()));
            }
            if let Some(missing) = err.downcast_ref::<crate::xlsx_import::MissingFxRates>() {
                let body = json!({
                    "missing_fx_rates": missing.currencies,
                    "message": "등록되지 않은 통화의 환율을 입력하세요."
                });
                return Ok((Status::UnprocessableEntity, to_json_response(&body)?));
            }
            Err((Status::BadRequest, format!("임포트 실패: {err:#}")))
        }
    }
}

#[derive(Deserialize)]
struct ImportJsonRequest {
    file_path: String,
    preview_id: Option<String>,
    account_number: Option<String>,
    company: Option<String>,
    #[serde(default)]
    dry_run: bool,
    allow_new_account: Option<bool>,
    valuation_date: Option<String>,
    fx_rates: Option<BTreeMap<String, f64>>,
}

#[post("/import-xlsx-path", data = "<data>", format = "application/json")]
async fn import_xlsx_json(_server: ServerFileAccess, db: Scope, data: Data<'_>) -> JsonApiResult {
    let req: ImportJsonRequest = read_json_body(data).await?;
    let opts = crate::xlsx_import::ImportOptions {
        preview_id: req.preview_id.as_deref(),
        account_number: req.account_number.as_deref(),
        company: req.company.as_deref(),
        dry_run: req.dry_run,
        allow_new_account: req.allow_new_account.unwrap_or(true),
        valuation_date: req.valuation_date.as_deref(),
        fx_rates: req.fx_rates.as_ref(),
    };
    let res = crate::xlsx_import::import_file(db.inner(), std::path::Path::new(&req.file_path), &opts)
        .await
        .map_err(|e| if e.is::<crate::xlsx_import::StalePreview>() {
            (Status::Conflict, e.to_string())
        } else {
            (Status::BadRequest, format!("임포트 실패: {e:#}"))
        })?;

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
async fn api_upsert_accounts(db: Scope, data: Data<'_>) -> JsonApiResult {
    let req: UpsertAccountsRequest = read_json_body(data).await?;
    let ids = ops::upsert_accounts(db.inner(), req.accounts)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    let portfolio =
        db.portfolio()
            .await
            .map_err(|e| (Status::InternalServerError, format!("{e:#}")))?;
    let (accounts, _) = summary::account_views(&portfolio);
    let saved: Vec<_> = accounts.into_iter().filter(|v| ids.contains(&v.account.id)).collect();
    to_json_response(&json!({ "saved": saved }))
}

#[delete("/accounts", data = "<data>", format = "application/json")]
async fn api_delete_accounts(db: Scope, data: Data<'_>) -> JsonApiResult {
    let req: IdsRequest = read_json_body(data).await?;
    let deleted = ops::delete_accounts(db.inner(), &req.ids)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

#[delete("/accounts/<id>")]
async fn api_delete_account_one(db: Scope, id: i64) -> JsonApiResult {
    let deleted = ops::delete_accounts(db.inner(), &[id])
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

#[post("/market-data", data = "<data>", format = "application/json")]
async fn api_update_market_data(db: Scope, data: Data<'_>) -> JsonApiResult {
    let input: ops::MarketDataInput = read_json_body(data).await?;
    let result = ops::update_market_data(db.inner(), input)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    let portfolio =
        db.portfolio()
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
async fn api_upsert_holdings(db: Scope, data: Data<'_>) -> JsonApiResult {
    let req: UpsertHoldingsRequest = read_json_body(data).await?;
    let res = ops::upsert_holdings(db.inner(), req.holdings)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    let portfolio = if db.combined {
        db.portfolio().await.map_err(auth::internal)?
    } else {
        // 개인 화면에서 숨긴 빈 잔고도 저장 응답에는 ID가 있어야 이후 갱신할 수 있다.
        let txn = db.inner().begin().await.map_err(auth::internal)?;
        let mut ledger = crate::model::load_raw_portfolio(&txn).await.map_err(auth::internal)?;
        ledger.resolve_stocks();
        txn.commit().await.map_err(auth::internal)?;
        ledger
    };
    let saved: Vec<_> = summary::holding_views(&portfolio)
        .into_iter()
        .filter(|h| res.ids.contains(&h.id))
        .collect();
    to_json_response(&json!({ "saved": saved, "warnings": res.warnings }))
}

#[delete("/holdings", data = "<data>", format = "application/json")]
async fn api_delete_holdings(db: Scope, data: Data<'_>) -> JsonApiResult {
    let req: IdsRequest = read_json_body(data).await?;
    let deleted = ops::delete_holdings(db.inner(), &req.ids)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

#[delete("/holdings/<id>")]
async fn api_delete_holding_one(db: Scope, id: i64) -> JsonApiResult {
    let deleted = ops::delete_holdings(db.inner(), &[id])
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

// ───────────────────────── 종목(stocks) · 자산배분 설정 API ─────────────────────────

#[derive(Deserialize)]
struct UpsertStocksRequest {
    #[serde(default)]
    create_only: bool,
    stocks: Vec<ops::StockInput>,
}

fn stock_is_registered(portfolio: &crate::model::Portfolio, symbol: &str) -> bool {
    portfolio.stocks.iter().any(|stock| crate::family::same_stock(stock, Some(symbol), ""))
}

#[get("/stocks/search?<query>")]
async fn search_stocks(db: Scope, query: &str) -> JsonApiResult {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 100 {
        return Err((Status::BadRequest, "종목명 또는 코드를 1~100자로 입력하세요".into()));
    }
    let listings = research::stocks::search(query).await
        .map_err(|_| (Status::BadGateway, "네이버 증권에서 종목을 검색하지 못했습니다. 다시 시도하세요".into()))?;
    let portfolio = db.portfolio().await.map_err(auth::internal)?;
    let results: Vec<_> = listings.into_iter().map(|stock| {
        let registered = stock_is_registered(&portfolio, &stock.symbol);
        let unresolved = crate::stock_review::unresolved(&portfolio, &stock.name);
        json!({"name":stock.name,"symbol":stock.symbol,"code":stock.code,"market":stock.market,"registered":registered,"unresolved_ids":unresolved})
    }).collect();
    to_json_response(&results)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchStock {
    #[serde(default)]
    reviewed: Vec<i64>,
    code: String,
}

#[post("/stocks/watchlist", data = "<data>", format = "application/json")]
async fn watch_stock(db: Scope, data: Data<'_>) -> JsonApiResult {
    let req: WatchStock = read_json_body(data).await?;
    let stock = research::stocks::lookup(req.code.trim()).await
        .map_err(|_| (Status::BadGateway, "네이버 증권에서 종목을 확인하지 못했습니다. 다시 시도하세요".into()))?
        .ok_or_else(|| (Status::BadRequest, "현재 등록할 수 있는 종목을 선택하세요".into()))?;
    let duplicate = || (Status::Conflict, "보유 또는 관심종목에 이미 등록되어 있습니다".into());
    if stock_is_registered(&db.portfolio().await.map_err(auth::internal)?, &stock.symbol) {
        return Err(duplicate());
    }
    let id = ops::add_watch_stock(db.inner(), &stock.symbol, &stock.name, Some(&stock.market), &req.reviewed).await
        .map_err(stock_admin::listing_error)?.ok_or_else(duplicate)?;
    to_json_response(&json!({"id":id,"name":stock.name}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WatchEtfStock {
    #[serde(default)]
    reviewed: Vec<i64>,
    etf: String,
    symbol: String,
}

#[post("/sectors/<id>/watchlist", data = "<data>", format = "application/json")]
async fn watch_etf_stock(db: Scope, id: i64, data: Data<'_>) -> JsonApiResult {
    let req: WatchEtfStock = read_json_body(data).await?;
    let portfolio = db.portfolio().await.map_err(auth::internal)?;
    // 클라이언트가 보내는 이름·비중을 신뢰하지 않고, 표시한 상위 종목에서 직접 찾는다.
    let fund = crate::research::comparison::top_holdings(&portfolio, id, &req.etf)
        .await.map_err(|e| (Status::BadRequest, e.to_string()))?;
    let symbol = req.symbol.trim().to_ascii_uppercase();
    let row = fund.rows.iter().find(|row| {
        row.symbol.as_deref() == Some(symbol.as_str()) && row.match_status != "unresolved"
    }).ok_or_else(|| (Status::BadRequest, "추가할 수 있는 ETF 상위 종목을 선택하세요".into()))?;
    if row.id.is_some() || row.tracked_stock_id.is_some() {
        return Err((Status::Conflict, "보유 또는 관심종목에 이미 등록되어 있습니다".into()));
    }
    let stock_id = ops::watch_etf_stock(db.inner(), id, &fund.symbol, &symbol, &row.name, &req.reviewed)
        .await.map_err(|e| {
            if e.is::<crate::stock_listings::ListingConflict>() {
                (Status::Conflict, e.to_string())
            } else {
                (Status::BadRequest, e.to_string())
            }
        })?;
    to_json_response(&json!({"id":stock_id}))
}

#[post("/stocks", data = "<data>", format = "application/json")]
async fn api_upsert_stocks(db: Scope, data: Data<'_>) -> JsonApiResult {
    let req: UpsertStocksRequest = read_json_body(data).await?;
    let res = ops::write_stocks(db.inner(), req.stocks, req.create_only)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    let portfolio =
        db.portfolio()
            .await
            .map_err(|e| (Status::InternalServerError, format!("{e:#}")))?;
    let saved: Vec<_> = summary::stock_views(&portfolio)
        .into_iter()
        .filter(|s| res.ids.contains(&s.id))
        .collect();
    to_json_response(&json!({ "saved": saved, "warnings": res.warnings }))
}

#[delete("/stocks", data = "<data>", format = "application/json")]
async fn api_delete_stocks(db: Scope, data: Data<'_>) -> JsonApiResult {
    let req: IdsRequest = read_json_body(data).await?;
    delete_view_stocks(db, &req.ids).await
}

#[delete("/stocks/<id>")]
async fn api_delete_stock_one(db: Scope, id: i64) -> JsonApiResult {
    delete_view_stocks(db, &[id]).await
}

async fn delete_view_stocks(db: Scope, ids: &[i64]) -> JsonApiResult {
    let portfolio = db.portfolio().await.map_err(auth::internal)?;
    if portfolio.holdings.iter().any(|h| {
        h.id < 0 && ids.contains(&h.stock_id) && summary::holding_is_nonzero(h)
    }) {
        return Err((Status::BadRequest, "가족 계좌에 보유 중인 종목입니다".into()));
    }
    let deleted = ops::delete_stocks(db.inner(), ids)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "deleted": deleted }))
}

#[post("/strategy/settings", data = "<data>", format = "application/json")]
async fn save_strategy_settings(db: Scope, data: Data<'_>) -> JsonApiResult {
    let input: ops::SettingsInput = read_json_body(data).await?;
    let settings = ops::update_settings(db.inner(), input)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&json!({ "settings": settings }))
}

#[get("/allocation/family-classifications")]
async fn family_classifications(db: Scope) -> JsonApiResult {
    let list = ops::family_classifications(db.inner()).await.map_err(auth::internal)?;
    to_json_response(&list)
}

#[delete("/allocation/family-classifications/<id>")]
async fn forget_family_classification(db: Scope, id: i64) -> Result<Status, auth::HttpError> {
    if !ops::forget_family_classification(db.inner(), id).await.map_err(auth::internal)? {
        return Err((Status::Conflict, "이미 삭제되었거나 내 관리 종목으로 전환되었습니다".into()));
    }
    Ok(Status::NoContent)
}

#[post("/allocation/asset-classes", data = "<data>", format = "application/json")]
async fn save_asset_classes(db: Scope, data: Data<'_>) -> JsonApiResult {
    let input: ops::SaveAssetClassesInput = read_json_body(data).await?;
    let res = ops::save_asset_classes(db.inner(), input)
        .await
        .map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&res)
}

#[post("/allocation/sectors", data = "<data>", format = "application/json")]
async fn save_sectors(db: Scope, data: Data<'_>) -> JsonApiResult {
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
async fn save_stocks_allocation(db: Scope, data: Data<'_>) -> JsonApiResult {
    let req: SaveStocksAllocationRequest = read_json_body(data).await?;
    let result = if req.stocks.iter().any(|s| s.id < 0) {
        if !db.combined {
            return Err((Status::BadRequest, "가족 전체 화면에서 분류할 종목을 선택하세요".into()));
        }
        ops::update_combined_allocations(db.inner(), req.stocks).await
    } else {
        ops::update_stock_allocations(db.inner(), req.stocks).await
    };
    let res = result.map_err(|e| (Status::BadRequest, format!("{e:#}")))?;
    to_json_response(&res)
}

// ───────────────────────── MCP (Streamable HTTP) ─────────────────────────

struct McpAccess(auth::McpIdentity);

struct ServerFileAccess;

fn origin_allowed(origin: &str, extra: &[String]) -> bool {
    if extra
        .iter()
        .any(|o| o.trim_end_matches('/') == origin.trim_end_matches('/'))
    {
        return true;
    }
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let host = if rest.starts_with('[') {
        rest.split(']').next().map(|h| format!("{h}]")).unwrap_or_default()
    } else {
        rest.split([':', '/']).next().unwrap_or_default().to_string()
    };
    matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub(crate) fn bearer<'r>(req: &'r Request<'_>) -> Option<&'r str> {
    let (scheme, token) = req.headers().get_one("Authorization")?.split_once(' ')?;
    let token = token.trim_start_matches(' ');
    (scheme.eq_ignore_ascii_case("Bearer") && !token.is_empty()).then_some(token)
}

#[rocket::async_trait]
impl<'r> FromRequest<'r> for ServerFileAccess {
    type Error = String;

    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        let cfg = req.rocket().state::<AppConfig>().unwrap();
        if let (Some(provided), Some(token)) = (bearer(req), cfg.xlsx_path_import_token.as_deref())
            && constant_time_eq(provided.as_bytes(), token.as_bytes())
        {
            return Outcome::Success(Self);
        }
        Outcome::Error((Status::Unauthorized, "서버 파일 임포트 인증이 필요합니다".into()))
    }
}

#[rocket::async_trait]
impl<'r> FromRequest<'r> for McpAccess {
    type Error = String;

    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        let log = mcp_auth_log::AuthLog::for_request(req);
        let Some(cfg) = req.rocket().state::<AppConfig>() else {
            log.reason("config_missing");
            return Outcome::Error((Status::InternalServerError, "config missing".into()));
        };
        if let Some(origin) = req.headers().get_one("Origin")
            && !origin_allowed(origin, &cfg.mcp_allowed_origins)
        {
            log.reason("origin_denied");
            return Outcome::Error((Status::Forbidden, "origin not allowed".into()));
        }
        let Some(token) = bearer(req) else {
            log.reason(if req.headers().contains("Authorization") {
                "malformed_authorization"
            } else {
                "missing_authorization"
            });
            return Outcome::Error((Status::Unauthorized, "HTTP MCP 토큰이 필요합니다".into()));
        };
        let db = req.rocket().state::<DatabaseConnection>().unwrap();
        let user = if token.strip_prefix("stock_at_").is_some_and(|value| value.len() == 43) {
            mcp_oauth::user(cfg, db, token, log).await
        } else {
            let user = auth::mcp_user(db, token).await;
            if matches!(user, Ok(None)) {
                log.reason(if token.starts_with("stock_rt_") {
                    "refresh_token_as_bearer"
                } else {
                    "unrecognized_bearer"
                });
            }
            user
        };
        match user {
            Ok(Some(user)) => Outcome::Success(Self(user)),
            Ok(None) => Outcome::Error((Status::Unauthorized, "토큰을 확인하세요".into())),
            Err(error) => {
                log.reason("internal_error");
                Outcome::Error(auth::internal(error))
            }
        }
    }
}

#[get("/integrations")]
async fn integration_status(db: Scope) -> JsonApiResult {
    let status = integrations::status(&db.store).await.map_err(auth::internal)?;
    to_json_response(&status)
}

#[post("/integrations/schedule", format = "application/json", data = "<data>")]
async fn integration_schedule(db: Scope, data: Data<'_>) -> JsonApiResult {
    integrations::save_schedule(&db.store, read_json_body(data).await?).await.map_err(integration_error)?;
    integration_status(db).await
}

#[post("/integrations/connections/<provider>", format = "application/json", data = "<data>")]
async fn integration_connection(db: Scope, provider: &str, data: Data<'_>) -> JsonApiResult {
    integrations::save_connection(&db.store, provider, read_json_body(data).await?).await.map_err(integration_error)?;
    integration_status(db).await
}

#[delete("/integrations/connections/<provider>")]
async fn integration_disconnect(db: Scope, provider: &str) -> JsonApiResult {
    integrations::remove_connection(&db.store, provider).await.map_err(integration_error)?;
    integration_status(db).await
}

#[post("/integrations/sync", format = "application/json", data = "<data>")]
async fn integration_sync(db: Scope, data: Data<'_>) -> Result<Status, (Status, String)> {
    let _: serde::de::IgnoredAny = read_json_body(data).await?;
    integrations::start(db.store.clone()).await.map_err(integration_error)?;
    Ok(Status::Accepted)
}

fn integration_error(error: anyhow::Error) -> (Status, String) {
    if error.downcast_ref::<sea_orm::DbErr>().is_some() {
        auth::internal(error)
    } else {
        (Status::BadRequest, error.to_string())
    }
}

#[get("/integrations/kb")]
async fn kb_status(db: Scope) -> JsonApiResult {
    let status = crate::kb::Kb::status(db.inner())
        .await
        .map_err(|_| (Status::InternalServerError, "KB 연결 상태 조회 실패".into()))?;
    to_json_response(&status)
}

#[post("/integrations/kb", format = "application/json", data = "<data>")]
async fn kb_save(db: Scope, data: Data<'_>) -> JsonApiResult {
    let _lock = db.store.sync.try_lock().map_err(|_| (Status::Conflict, "동기화가 진행 중입니다".into()))?;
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
    let status =
        db.store
            .kb
            .connect(db.inner(), keys)
            .await
            .map_err(|e| (Status::BadRequest, e.to_string()))?;
    to_json_response(&status)
}

#[post("/integrations/kb/test")]
async fn kb_test(db: Scope) -> JsonApiResult {
    let status =
        db.store
            .kb
            .test(db.inner())
            .await
            .map_err(|e| (Status::BadRequest, e.to_string()))?;
    to_json_response(&status)
}

#[delete("/integrations/kb")]
async fn kb_disconnect(db: Scope) -> JsonApiResult {
    let _lock = db.store.sync.try_lock().map_err(|_| (Status::Conflict, "동기화가 진행 중입니다".into()))?;
    let status =
        db.store
            .kb
            .disconnect(db.inner())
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
    cfg: &State<AppConfig>,
    stores: &State<Portfolios>,
    data: Data<'_>,
) -> McpResponse {
    let body = match data.open(4.mebibytes()).into_string().await {
        Ok(s) if s.is_complete() => s.into_inner(),
        Ok(_) => return McpResponse::Error(Status::PayloadTooLarge, "request body too large".into()),
        Err(e) => return McpResponse::Error(Status::BadRequest, e.to_string()),
    };
    let store = stores.open(&access.0.user).await;
    let transport = mcp::Transport::Http {
        oauth: mcp_oauth::issuer(cfg).is_some(),
        family_read: access.0.family_read,
    };
    match mcp::handle_raw(&store.db, Some(&store.kb), &body, transport).await {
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
        .manage(auth::Google::default())
        .manage(mcp_oauth::RefreshRequests::default())
        .manage(graphql::build_schema())
        .manage(Portfolios::new(db.clone(), &config))
        .manage(db)
        .manage(config)
        .attach(rocket::fairing::AdHoc::on_liftoff("자동 연동", |rocket| Box::pin(async move {
            let shutdown = rocket.shutdown();
            let stores = rocket.state::<Portfolios>().unwrap().clone();
            tokio::spawn(async move { integrations::schedule_loop(&stores, shutdown).await });
        })))
        .attach(rocket::fairing::AdHoc::on_response(
            "응답 보안 헤더와 MCP 인증 로그",
            |req, res| {
                Box::pin(async move {
                    mcp_auth_log::write(req, res.status());
                    let path = req.uri().path().as_str();
                    let mcp = path.trim_end_matches('/') == "/mcp";
                    if path.starts_with("/api/") || path.starts_with("/oauth/") || mcp {
                        res.set_raw_header("Cache-Control", "no-store");
                        // 승인 폼의 POST에는 브라우저의 같은 출처 Origin 헤더가 필요하다.
                        let consent_page = path.trim_end_matches('/') == "/oauth/consent"
                            && req.method() == Method::Get && res.status() == Status::Ok;
                        let policy = if consent_page { "same-origin" } else { "no-referrer" };
                        res.set_raw_header("Referrer-Policy", policy);
                    }
                    if path.starts_with("/oauth/") {
                        res.set_raw_header("Pragma", "no-cache");
                        res.set_raw_header("Content-Security-Policy", "default-src 'none'; frame-ancestors 'none'; base-uri 'none'");
                    }
                    if mcp && res.status() == Status::Unauthorized {
                        let cfg = req.rocket().state::<AppConfig>().unwrap();
                        res.set_raw_header("WWW-Authenticate", mcp_oauth::challenge(cfg, bearer(req).is_some()));
                    }
                })
            },
        ))
        .mount("/api", auth::routes())
        .mount("/api", stock_admin::routes())
        .mount("/api", crate::strategy_templates::routes())
        .mount(
            "/api",
            routes![
                graphql_post,
                graphql_get,
                graphiql,
                health,
                integration_status,
                integration_schedule,
                integration_connection,
                integration_disconnect,
                integration_sync,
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
                search_stocks,
                watch_stock,
                watch_etf_stock,
                api_delete_stocks,
                api_delete_stock_one,
                save_strategy_settings,
                family_classifications,
                forget_family_classification,
                save_asset_classes,
                save_sectors,
                save_stocks_allocation
            ],
        )
        .mount("/", routes![mcp_post, mcp_get, mcp_delete])
        .mount("/", mcp_oauth::routes());

    if static_dir.join("index.html").is_file() {
        rocket.mount("/", FileServer::from(static_dir))
    } else {
        eprintln!(
            "[web] {} 에 빌드 결과가 없어 안내 페이지를 제공합니다",
            static_dir.display()
        );
        rocket.mount("/", routes![web_missing])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rocket::local::asynchronous::Client;
    use serde_json::{Value, json};

    pub(super) async fn login(client: &Client, sub: &str, email: &str) -> rocket::http::Cookie<'static> {
        let app = client.rocket();
        let token = auth::sign_in(
            app.state().unwrap(),
            app.state().unwrap(),
            sub,
            email,
        )
        .await
        .unwrap();
        rocket::http::Cookie::new("portfolio_session", token)
    }

    pub(super) async fn test_client(seed: bool) -> (Client, tempfile::TempDir, rocket::http::Cookie<'static>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portfolio.db");
        let (client, session) = client_for(crate::db::DatabaseTarget::Sqlite(path), dir.path(), seed).await;
        (client, dir, session)
    }

    pub(super) async fn client_for(target: crate::db::DatabaseTarget, key_dir: &std::path::Path, seed: bool)
        -> (Client, rocket::http::Cookie<'static>)
    {
        let db = target.connect().await.expect("임시 DB 열기");
        if seed {
            crate::seed::seed_example(&crate::portfolio_db::PortfolioDb::default_portfolio(db.clone()), true).await.expect("시드 입력");
        }
        let cfg = AppConfig {
            database_path: target,
            mysql_key_dir: key_dir.to_owned(),
            static_dir: PathBuf::from("../web/dist"),
            xlsx_path_import_token: None,
            mcp_allowed_origins: Vec::new(),
            mcp_oauth_redirect_uris: Vec::new(),
            mcp_oauth_allow_dynamic_redirects: false,
            legacy_owner_email: Some("owner@example.com".into()),
            system_admin_email: Some("stock-admin@example.com".into()),
            google_client_id: "test-client".into(),
            google_client_secret: "test-secret".into(),
            public_url: default_public_url(),
        };
        let rocket = build(rocket::Config::figment(), cfg, db);
        let client = Client::tracked(rocket).await.expect("Rocket 클라이언트 생성");
        let session = login(&client, "owner", "owner@example.com").await;
        (client, session)
    }

    async fn issue_token(client: &Client, session: &rocket::http::Cookie<'static>) -> String {
        let res = client.post("/api/auth/mcp-token").cookie(session.clone()).dispatch().await;
        assert_eq!(res.status(), Status::Ok);
        assert_eq!(res.headers().get_one("Cache-Control"), Some("no-store"));
        res.into_json::<Value>().await.unwrap()["token"].as_str().unwrap().to_owned()
    }

    #[tokio::test]
    async fn xlsx_upload_registers_missing_fx_rates_with_holdings() {
        use crate::entity::holding;
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

        let (client, dir, session) = test_client(false).await;
        let db = crate::db::connect(&dir.path().join("portfolio.db")).await.unwrap();
        let upload = |file_name: &str, fields: &[(&str, &str)]| {
            let mut body = Vec::new();
            for (name, value) in fields {
                body.extend_from_slice(
                    format!("--test-boundary\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
                );
            }
            body.extend_from_slice(format!(
                "--test-boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{file_name}\"\r\nContent-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet\r\n\r\n",
            ).as_bytes());
            body.extend_from_slice(include_bytes!("../tests/fixtures/multi_currency_holdings.xlsx"));
            body.extend_from_slice(b"\r\n--test-boundary--\r\n");
            client
                .post("/api/import-xlsx")
                .header(ContentType::new("multipart", "form-data").with_params(("boundary", "test-boundary")))
                .cookie(session.clone())
                .body(body)
        };

        let file = "holdings.report-2025-12-18.xlsx";
        let res = upload(file, &[]).dispatch().await;
        assert_eq!(res.status(), Status::UnprocessableEntity);
        assert_eq!(res.into_json::<Value>().await.unwrap()["missing_fx_rates"], json!(["JPY", "USD"]));

        let res = upload(file, &[("fx_rates", r#"{"USD":1400,"JPY":0}"#)]).dispatch().await;
        assert_eq!(res.status(), Status::BadRequest);
        assert!(res.into_string().await.unwrap().contains("JPY 환율"));

        let rates = ("fx_rates", r#"{"USD":1400,"JPY":9}"#);
        let res = upload(file, &[rates, ("allow_new_account", "false")]).dispatch().await;
        assert_eq!(res.status(), Status::BadRequest);
        assert!(res.into_string().await.unwrap().contains("등록되지 않은 계좌"));
        assert_eq!(crate::model::load_fx_rates(&db).await.unwrap().len(), 1);

        let res = upload(file, &[rates, ("dry_run", "true")]).dispatch().await;
        assert_eq!(res.status(), Status::Ok);
        let preview = res.into_json::<Value>().await.unwrap();
        assert_eq!(preview["accounts"][0]["inserted"], 2);
        assert_eq!(preview["accounts"][0]["changes"][0]["action"], "insert");
        let id = ("preview_id", preview["preview_id"].as_str().unwrap());
        assert_eq!(crate::model::load_fx_rates(&db).await.unwrap().len(), 1);
        assert!(crate::model::load_accounts(&db).await.unwrap().is_empty());
        assert!(crate::model::load_stocks(&db).await.unwrap().is_empty());
        assert!(crate::model::load_holdings(&db).await.unwrap().is_empty());

        let res = upload(file, &[rates, id]).dispatch().await;
        assert_eq!(res.status(), Status::Ok);
        assert_eq!(res.into_json::<Value>().await.unwrap()["accounts"][0]["inserted"], 2);
        assert_eq!(upload(file, &[rates, id]).dispatch().await.status(), Status::Conflict);

        let res = upload("holdings-2025-12-19.xlsx", &[("fx_rates", r#"{"USD":1500}"#)]).dispatch().await;
        assert_eq!(res.status(), Status::Ok);
        assert_eq!(res.into_json::<Value>().await.unwrap()["accounts"][0]["updated"], 2);
        let rates: BTreeMap<_, _> = crate::model::load_fx_rates(&db).await.unwrap()
            .into_iter().map(|rate| (rate.currency, rate.rate)).collect();
        assert_eq!(rates["USD"], 1400.0);
        assert_eq!(rates["JPY"], 9.0);
        assert_eq!(crate::model::load_holdings(&db).await.unwrap().len(), 2);

        let response = client
            .post("/api/graphql")
            .cookie(session.clone())
            .header(ContentType::JSON)
            .body(r#"{"query":"{ summary { accounts { lastSyncedAt } } }"}"#)
            .dispatch()
            .await
            .into_json::<Value>()
            .await
            .unwrap();
        let accounts = response["data"]["summary"]["accounts"].as_array().unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0]["lastSyncedAt"], "2025-12-18T15:00:00.000Z");

        let holdings = || holding::Entity::find()
            .filter(holding::Column::PortfolioId.eq(db.id))
            .order_by_asc(holding::Column::Id);
        let before = holdings().all(&db.conn).await.unwrap();
        let valuation_date = crate::model::load_settings(&db).await.unwrap().valuation_date;
        let res = upload("holdings-2025-12-17.xlsx", &[("valuation_date", "2025-12-17")]).dispatch().await;
        assert_eq!(res.status(), Status::BadRequest);
        assert!(res.into_string().await.unwrap().contains("마지막 동기화 시각(2025-12-19 00:00:00)보다 오래되었습니다"));
        assert_eq!(crate::model::load_settings(&db).await.unwrap().valuation_date, valuation_date);
        assert_eq!(crate::model::load_accounts(&db).await.unwrap()[0].last_synced_at.as_deref(), Some("2025-12-18T15:00:00.000Z"));
        assert_eq!(holdings().all(&db.conn).await.unwrap(), before);

        let before_upload = chrono::Utc::now().timestamp_millis();
        let res = upload("holdings.xlsx", &[]).dispatch().await;
        let after_upload = chrono::Utc::now().timestamp_millis();
        assert_eq!(res.status(), Status::Ok);
        assert_eq!(res.into_json::<Value>().await.unwrap()["accounts"][0]["updated"], 2);
        let accounts = crate::model::load_accounts(&db).await.unwrap();
        let synced_at = chrono::DateTime::parse_from_rfc3339(accounts[0].last_synced_at.as_deref().unwrap())
            .unwrap()
            .timestamp_millis();
        assert!((before_upload..=after_upload).contains(&synced_at));
    }

    #[tokio::test]
    async fn mcp_tokens_are_account_scoped_rotatable_and_revocable() {
        let (client, _dir, owner) = test_client(false).await;
        check_token_lifecycle(&client, owner).await;
    }

    pub(super) async fn check_token_lifecycle(client: &Client, owner: rocket::http::Cookie<'static>) {
        use rocket::http::Header;
        let member = login(client, "member", "member@example.com").await;
        let management = "/api/auth/mcp-token";
        assert_eq!(client.post(management).dispatch().await.status(), Status::Unauthorized);
        assert_eq!(client.post(management).cookie(owner.clone())
            .header(Header::new("Origin", "https://other.example")).dispatch().await.status(), Status::Forbidden);

        let owner_token = issue_token(client, &owner).await;
        let member_token = issue_token(client, &member).await;
        let status = client.get(management).cookie(owner.clone()).dispatch().await.into_json::<Value>().await.unwrap();
        assert!(status["created_at"].is_string());
        assert!(status.get("token").is_none());

        let mcp_request = |token: &str, body: Value| client.post("/mcp")
            .header(Header::new("Authorization", format!("Bearer {token}")))
            .body(body.to_string());
        let call = |name: &str, arguments: Value| json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":name,"arguments":arguments}
        });
        let update = call("update_settings", json!({"title":"Member private portfolio"}));
        let response = mcp_request(&member_token, update).cookie(owner.clone())
            .dispatch().await.into_json::<Value>().await.unwrap();
        assert_eq!(response["result"]["isError"], false);
        let strategy = call("get_strategy", json!({}));
        let member_strategy = mcp_request(&member_token, strategy.clone()).dispatch().await.into_string().await.unwrap();
        let owner_strategy = mcp_request(&owner_token, strategy).dispatch().await.into_string().await.unwrap();
        assert!(member_strategy.contains("Member private portfolio"));
        assert!(!owner_strategy.contains("Member private portfolio"));

        let tools = json!({"jsonrpc":"2.0", "id":2, "method":"tools/list"});
        let batch = json!([tools.clone(), call("import_holdings_xlsx", json!({"file_path":"server.xlsx"}))]);
        let response = mcp_request(&member_token, batch).dispatch().await.into_json::<Value>().await.unwrap();
        let listed = response[0]["result"]["tools"].as_array().unwrap();
        assert!(listed.iter().all(|tool| tool["name"] != "import_holdings_xlsx"));
        assert_eq!(response[1]["error"]["code"], -32602);
        assert_eq!(client.post("/api/import-xlsx-path").cookie(member.clone())
            .header(Header::new("Authorization", format!("Bearer {member_token}")))
            .header(ContentType::JSON).body("{}").dispatch().await.status(), Status::Unauthorized);

        let new_token = issue_token(client, &member).await;
        assert_eq!(mcp_request(&member_token, tools.clone()).dispatch().await.status(), Status::Unauthorized);
        assert_eq!(mcp_request(&new_token, tools.clone()).dispatch().await.status(), Status::Ok);
        assert_eq!(client.delete(management).cookie(member).dispatch().await.status(), Status::NoContent);
        assert_eq!(mcp_request(&new_token, tools.clone()).dispatch().await.status(), Status::Unauthorized);
        assert_eq!(mcp_request(&owner_token, tools).dispatch().await.status(), Status::Ok);
    }

    #[tokio::test]
    async fn integration_settings_are_authenticated_and_do_not_return_credentials() {
        let (client, _dir, session) = test_client(false).await;
        check_integration_settings(&client, &session).await;
    }

    pub(super) async fn check_integration_settings(client: &Client, session: &rocket::http::Cookie<'static>) {
        let base = "/api/integrations";
        assert_eq!(client.get(base).dispatch().await.status(), Status::Unauthorized);
        let status = client.get(base).cookie(session.clone()).dispatch().await.into_json::<Value>().await.unwrap();
        assert_eq!(status["schedule"]["interval_hours"], 24);

        let post = |path: &str, body: Value| client.post(format!("{base}/{path}"))
            .cookie(session.clone()).header(ContentType::JSON).body(body.to_string());
        let response = post(
            "connections/samsungpop",
            json!({"sync_holdings":false,"fields":{"user_id":"viewer","user_password":"fixture-password"}}),
        )
        .dispatch()
        .await;
        assert_eq!(response.status(), Status::BadRequest);
        assert_eq!(
            response.into_string().await.unwrap(),
            "지원하지 않는 연동입니다"
        );
        let response = post("connections/kis", json!({
            "sync_holdings": true,
            "fields":{"app_key":"fixture-key","app_secret":"fixture-secret","account_number":"123","product_code":"01"}
        })).dispatch().await;
        assert_eq!(response.status(), Status::BadRequest);
        assert!(response.into_string().await.unwrap().contains("계좌번호 앞 8자리"));
        let response = post("connections/kiwoom_rest", json!({
            "sync_holdings": true,
            "fields":{"app_key":"fixture-key","app_secret":"fixture-secret","account_number":"123"}
        })).dispatch().await;
        assert_eq!(response.status(), Status::BadRequest);
        assert!(response.into_string().await.unwrap().contains("키움증권 계좌번호 10자리"));
        let response = post("connections/toss", json!({
            "sync_holdings": true,
            "fields":{"client_id":"fixture-id","client_secret":"fixture-secret"}
        })).dispatch().await;
        assert_eq!(response.status(), Status::BadRequest);
        assert_eq!(response.into_string().await.unwrap(), "토스증권 계좌번호를 입력하세요");
        let response = post("connections/ls", json!({
            "sync_holdings": true,
            "fields":{"app_key":"fixture-key","app_secret":"fixture-secret"}
        })).dispatch().await;
        assert_eq!(response.status(), Status::BadRequest);
        assert_eq!(response.into_string().await.unwrap(), "LS증권 계좌번호를 입력하세요");

        let response = post("connections/koreaexim", json!({"sync_holdings":false,"fields":{"api_key":"private-key-value"}}))
            .dispatch().await;
        assert_eq!(response.status(), Status::Ok);
        let body = response.into_string().await.unwrap();
        assert!(!body.contains("private-key-value"));
        let status: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            status["connections"]["koreaexim"],
            json!({
                "configured": true,
                "sync_holdings": false,
                "public_fields": {},
                "saved_secrets": ["api_key"],
            })
        );
        assert_eq!(post("sync", json!({})).dispatch().await.status(), Status::BadRequest);
        for (hours, fx_provider, provider) in [
            (12, "koreaexim", "kiwoom_rest"),
            (24, "koreaexim", "kis"),
            (168, "toss", "toss"),
            (24, "koreaexim", "ls"),
            (13, "koreaexim", "kb"),
        ] {
            let response = post("schedule", json!({"interval_hours":hours,"fx_provider":fx_provider,"quote_provider":provider}))
                .dispatch().await;
            if hours == 13 {
                assert_eq!(response.status(), Status::BadRequest);
            } else {
                let body = response.into_json::<Value>().await.unwrap();
                assert_eq!(body["schedule"]["interval_hours"], hours);
                assert_eq!(body["schedule"]["fx_provider"], fx_provider);
                assert_eq!(body["schedule"]["quote_provider"], provider);
            }
        }
        let other = login(client, "integration-other", "integration-other@example.com").await;
        let status = client.get(base).cookie(other).dispatch().await.into_json::<Value>().await.unwrap();
        assert_eq!(status["schedule"]["interval_hours"], 24);
        assert!(status["schedule"]["fx_provider"].is_null());
        assert_eq!(status["connections"], json!({}));
    }

    #[tokio::test]
    async fn kb_settings_auth_and_secret_free_status() {
        use rocket::http::Header;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kb.db");
        let (figment, cfg) = crate::load_config(Some(path.clone())).unwrap();
        let db = crate::db::connect(&path).await.unwrap();
        let client = Client::tracked(build(figment, cfg, db.conn)).await.unwrap();
        let session = login(&client, "member", "test@example.com").await;
        let token = issue_token(&client, &session).await;
        assert_eq!(
            client.get("/api/integrations/kb").dispatch().await.status(),
            Status::Unauthorized
        );
        let res = client
            .get("/api/integrations/kb")
            .cookie(session.clone())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let value: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert_eq!(value, json!({"configured":false,"verified_at":null}));
        let res = client
            .post("/api/integrations/kb")
            .cookie(session.clone())
            .header(ContentType::JSON)
            .body(r#"{"app_key":false,"app_secret":"secret-must-not-echo"}"#)
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::BadRequest);
        assert!(!res.into_string().await.unwrap().contains("secret-must-not-echo"));
        assert_eq!(
            client
                .post("/api/integrations/kb/test")
                .cookie(session.clone())
                .dispatch()
                .await
                .status(),
            Status::BadRequest
        );
        assert_eq!(
            client
                .delete("/api/integrations/kb")
                .cookie(session.clone())
                .header(Header::new("Origin", "https://other.example"))
                .dispatch()
                .await
                .status(),
            Status::Forbidden
        );
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query_kb","arguments":{"kind":"fx"}}});
        let res = client
            .post("/mcp")
            .header(Header::new("Authorization", format!("Bearer {token}")))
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
        let (client, _dir, session) = test_client(true).await;

        // 1) GraphQL strategy + summary + stocks + holdings 조회
        let gql = json!({
            "query": "{ strategy { assetClasses { code name targetWeight tolerancePp sortOrder } sectors { id name description targetWeight maxWeight tolerancePp sortOrder } assetClassTargetSum sectorTargetSum } stocks { id name assetClass sector held holdingCount } holdings { id stockId name assetClass sector } }"
        });
        let res = client
            .post("/api/graphql")
            .cookie(session.clone())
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
            .cookie(session.clone())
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
            .cookie(session.clone())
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
            .post("/api/allocation/stocks").cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({ "stocks": [{ "id": first_equity_stock_id, "asset_class": "equity", "sector": "Space & Defense" }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(bad_res.status(), Status::BadRequest);

        let allocations = json!([{"sector":"Space & Defense","weight":65.0},{"sector":"Energy","weight":25.0}]);
        let ok_res = client
            .post("/api/allocation/stocks").cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({ "stocks": [{ "id": first_equity_stock_id, "asset_class": "equity", "sector_allocations": allocations, "sector_change_reason": "테스트 섹터 이동" }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(ok_res.status(), Status::Ok);

        // 5) GraphQL로 변경 결과 확인 (섹터 변경 이력 포함)
        let check_gql = json!({
            "query": "{ summary { assetClasses { code name targetWeight } } sectorChanges(limit: 5) { stockId toSector toSectorAllocations { sector weight } reason } stocks(sector: \"energy\") { id sectorAllocations { sector weight } } }"
        });
        let res = client
            .post("/api/graphql")
            .cookie(session.clone())
            .header(ContentType::JSON)
            .body(check_gql.to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let check: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert_eq!(check["data"]["summary"]["assetClasses"].as_array().unwrap().len(), 5);
        assert_eq!(check["data"]["sectorChanges"][0]["stockId"], first_equity_stock_id);
        assert_eq!(check["data"]["sectorChanges"][0]["toSector"], "Space & Defense");
        assert_eq!(check["data"]["sectorChanges"][0]["toSectorAllocations"], allocations);
        assert!(check["data"]["stocks"].as_array().unwrap().iter().any(|stock| {
            stock["id"] == first_equity_stock_id && stock["sectorAllocations"] == allocations
        }));
        assert_eq!(check["data"]["sectorChanges"][0]["reason"], "테스트 섹터 이동");
    }

    #[tokio::test]
    async fn fact_rest_apis_accounts_market_data_holdings_and_stocks_lifecycle() {
        let (client, _dir, session) = test_client(false).await;

        // 1) 계좌 등록 (POST /api/accounts)
        let res = client
            .post("/api/accounts").cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({ "accounts": [{ "company": "미래에셋증권", "account_number": "123-45-678901", "account_type": "isa", "create_only": true }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let acc_body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        let acc_id = acc_body["saved"][0]["id"].as_i64().unwrap();

        let duplicate = client
            .post("/api/accounts").cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({ "accounts": [{ "company": "미래에셋증권", "account_number": "12345678901", "account_type": "cma", "create_only": true }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(duplicate.status(), Status::BadRequest);

        // 2) 환율·기준일 등록 (POST /api/market-data)
        let res = client
            .post("/api/market-data")
            .cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({ "valuation_date": "2026-12-01", "fx_rates": { "USD": 1400.0 } }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);

        // 3) 미보유 모니터링 종목 등록 (POST /api/stocks)
        let res = client
            .post("/api/stocks").cookie(session.clone())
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
            .post("/api/holdings").cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({ "holdings": [{ "stock_id": stock_id, "account_id": acc_id, "currency": "USD", "quantity": 10.0, "price": 500.0 }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let h_body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert_eq!(h_body["saved"][0]["value_krw"], 7_000_000.0);

        // 5) 시세 재평가 (POST /api/market-data, symbol 기준)
        let res = client
            .post("/api/market-data")
            .cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({ "prices": [{ "symbol": "VOO", "price": 550.0 }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let md_body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert_eq!(md_body["total_value_krw"], 7_700_000.0);

        // 6) 보유 중인 종목은 삭제 거부
        let bad_del_stock = client
            .delete(format!("/api/stocks/{stock_id}"))
            .cookie(session.clone())
            .dispatch()
            .await;
        assert_eq!(bad_del_stock.status(), Status::BadRequest);

        // 7) 계좌를 삭제하면 해당 잔고만 삭제되고 같은 종목의 계좌 미지정 잔고는 유지
        let res = client
            .post("/api/holdings")
            .cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({ "holdings": [{ "stock_id": stock_id, "market_value": 100_000.0 }] }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let unassigned: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        let unassigned_id = unassigned["saved"][0]["id"].as_i64().unwrap();

        let ok_del_acc = client
            .delete("/api/accounts")
            .cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({ "ids": [acc_id] }).to_string())
            .dispatch()
            .await;
        assert_eq!(ok_del_acc.status(), Status::Ok);

        let res = client
            .post("/api/graphql")
            .cookie(session.clone())
            .header(ContentType::JSON)
            .body(json!({
                "query": "{ accounts { id } holdings { id stockId accountId valueKrw } summary { totalValue } }"
            }).to_string())
            .dispatch()
            .await;
        assert_eq!(res.status(), Status::Ok);
        let result: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
        assert_eq!(result["data"]["accounts"], json!([]));
        assert_eq!(
            result["data"]["holdings"],
            json!([{ "id": unassigned_id, "stockId": stock_id, "accountId": null, "valueKrw": 100_000.0 }])
        );
        assert_eq!(result["data"]["summary"]["totalValue"], 100_000.0);

        // 8) 남은 보유 잔고를 삭제하면 종목 삭제 성공
        let ok_del_h = client
            .delete(format!("/api/holdings/{unassigned_id}"))
            .cookie(session.clone())
            .dispatch()
            .await;
        assert_eq!(ok_del_h.status(), Status::Ok);
        let ok_del_stock = client
            .delete(format!("/api/stocks/{stock_id}"))
            .cookie(session.clone())
            .dispatch()
            .await;
        assert_eq!(ok_del_stock.status(), Status::Ok);
    }

    pub(super) fn web_query(name: &str) -> String {
        let api_ts = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../web/src/api.ts"))
            .expect("web/src/api.ts 읽기");
        let operation = format!("query {name}(");
        api_ts.split("/* GraphQL */ `").skip(1)
            .filter_map(|chunk| chunk.split_once('`'))
            .find_map(|(query, _)| query.contains(&operation).then(|| query.to_owned()))
            .unwrap_or_else(|| panic!("web/src/api.ts에 {name} 쿼리가 없습니다"))
    }

    #[tokio::test]
    async fn web_dashboard_graphql_query_matches_server_schema() {
        let (client, _dir, session) = test_client(true).await;
        let query = web_query("Dashboard");

        for include_holdings in [false, true] {
            let res = client
                .post("/api/graphql")
                .cookie(session.clone())
                .header(ContentType::JSON)
                .body(json!({ "query": query, "variables": { "changeLimit": 20, "includeHoldings": include_holdings } }).to_string())
                .dispatch()
                .await;
            assert_eq!(res.status(), Status::Ok);
            let body: Value = res.into_json().await.unwrap();
            assert!(body.get("errors").is_none(), "DASHBOARD_QUERY 스키마 불일치: {body}");
            let data = &body["data"];
            assert_eq!(data["summary"]["stockCount"], 32);
            assert_eq!(data["stocks"].as_array().unwrap().len(), 32);
            if include_holdings {
                assert_eq!(data["holdings"].as_array().unwrap().len(), 32);
            } else {
                assert!(data.get("holdings").is_none());
            }
        }
    }
}

#[cfg(test)]
#[path = "family_tests.rs"]
mod family_tests;

#[cfg(test)]
#[path = "mcp_oauth_tests.rs"]
mod mcp_oauth_tests;
