//! Rocket 서버: GraphQL API(/api/graphql, 대시보드용), MCP Streamable HTTP(/mcp), 정적 파일(/).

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
use tokio::io::AsyncReadExt;

use crate::graphql::{self, AppSchema};
use crate::mcp;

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
}

#[post("/import-xlsx", data = "<form>")]
async fn import_xlsx_upload(
    db: &State<DatabaseConnection>,
    form: Form<ImportUpload<'_>>,
) -> Result<(ContentType, String), (Status, String)> {
    let mut bytes = Vec::new();
    let mut file = form
        .file
        .open()
        .await
        .map_err(|e| (Status::BadRequest, format!("파일 열기 실패: {e}")))?;
    file.read_to_end(&mut bytes)
        .await
        .map_err(|e| (Status::BadRequest, format!("파일 읽기 실패: {e}")))?;

    let res = crate::xlsx_import::import_bytes(
        db.inner(),
        bytes,
        form.account_number.as_deref(),
        form.company.as_deref(),
    )
    .await
    .map_err(|e| (Status::BadRequest, format!("임포트 실패: {e:#}")))?;

    let json = serde_json::to_string(&res).map_err(|e| (Status::InternalServerError, e.to_string()))?;
    Ok((ContentType::JSON, json))
}

#[derive(Deserialize)]
struct ImportJsonRequest {
    file_path: String,
    account_number: Option<String>,
    company: Option<String>,
}

#[post("/import-xlsx-path", data = "<data>", format = "application/json")]
async fn import_xlsx_json(
    db: &State<DatabaseConnection>,
    data: Data<'_>,
) -> Result<(ContentType, String), (Status, String)> {
    let body = match data.open(1.mebibytes()).into_string().await {
        Ok(s) if s.is_complete() => s.into_inner(),
        Ok(_) => return Err((Status::PayloadTooLarge, "요청 본문이 너무 큽니다".into())),
        Err(e) => return Err((Status::BadRequest, e.to_string())),
    };
    let req: ImportJsonRequest = serde_json::from_str(&body)
        .map_err(|e| (Status::BadRequest, format!("JSON 파싱 실패: {e}")))?;

    let res = crate::xlsx_import::import_file(
        db.inner(),
        std::path::Path::new(&req.file_path),
        req.account_number.as_deref(),
        req.company.as_deref(),
    )
    .await
    .map_err(|e| (Status::BadRequest, format!("임포트 실패: {e:#}")))?;

    let json = serde_json::to_string(&res).map_err(|e| (Status::InternalServerError, e.to_string()))?;
    Ok((ContentType::JSON, json))
}

// ───────────────────────── MCP (Streamable HTTP) ─────────────────────────

/// Origin 검증(DNS rebinding 방지)과 선택적 Bearer 토큰 인증
pub struct McpAccess;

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
        Outcome::Success(McpAccess)
    }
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
async fn mcp_post(_access: McpAccess, db: &State<DatabaseConnection>, data: Data<'_>) -> McpResponse {
    let body = match data.open(4.mebibytes()).into_string().await {
        Ok(s) if s.is_complete() => s.into_inner(),
        Ok(_) => return McpResponse::Error(Status::PayloadTooLarge, "request body too large".into()),
        Err(e) => return McpResponse::Error(Status::BadRequest, e.to_string()),
    };
    match mcp::handle_raw(db.inner(), &body).await {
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
        .manage(config)
        .mount("/api", routes![graphql_post, graphql_get, graphiql, health, import_xlsx_upload, import_xlsx_json])
        .mount("/", routes![mcp_post, mcp_get, mcp_delete]);

    if static_dir.join("index.html").is_file() {
        rocket.mount("/", FileServer::from(static_dir))
    } else {
        eprintln!("[web] {} 에 빌드 결과가 없어 안내 페이지를 제공합니다", static_dir.display());
        rocket.mount("/", routes![web_missing])
    }
}
