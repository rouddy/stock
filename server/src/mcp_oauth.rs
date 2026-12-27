//! Streamable HTTP MCP용 OAuth 인가 서버. 웹 세션은 동의 화면에서만 사용한다.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use anyhow::Result;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use rocket::form::{self, Form, FromForm};
use rocket::http::{Cookie, CookieJar, Status};
use rocket::response::{self, Redirect, Responder, content::RawHtml, status::Custom};
use rocket::serde::json::{Json, Value, json};
use rocket::{Request, Route, State, get, post, routes};
use sea_orm::{ConnectionTrait, DatabaseConnection, TransactionTrait};
use serde::Deserialize;
use tokio::sync::Mutex as AsyncMutex;

use crate::auth::{self, HttpError, User, hash, random, sql};
use crate::mcp_auth_log::AuthLog;
use crate::web::AppConfig;

pub(crate) const PENDING_COOKIE: &str = "stock_mcp_oauth_request";
pub(crate) const SCOPE: &str = "portfolio";
const RESOURCE_METADATA: &str = "/.well-known/oauth-protected-resource/mcp";
const REQUEST_LIFETIME: i64 = 600;
const CODE_LIFETIME: i64 = 120;
const ACCESS_LIFETIME: i64 = 3600;
const REFRESH_LIFETIME: i64 = 30 * 86400;
const GRANT_TYPES: [&str; 2] = ["authorization_code", "refresh_token"];

struct OAuthError(Status, &'static str);
type OAuthResult<T> = std::result::Result<T, OAuthError>;

impl<'r> Responder<'r, 'static> for OAuthError {
    fn respond_to(self, req: &'r Request<'_>) -> response::Result<'static> {
        AuthLog::for_request(req).oauth_error.get_or_init(|| self.1);
        Custom(self.0, Json(json!({"error": self.1}))).respond_to(req)
    }
}

fn oauth_error(status: Status, error: &'static str) -> OAuthError {
    OAuthError(status, error)
}

fn internal(error: impl std::fmt::Display) -> OAuthError {
    auth::internal(error);
    oauth_error(Status::InternalServerError, "server_error")
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub(crate) fn issuer(cfg: &AppConfig) -> Option<String> {
    let url = Url::parse(&cfg.public_url).ok()?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    (auth::configured(cfg)
        && (url.scheme() == "https" || (url.scheme() == "http" && loopback))
        && url.host().is_some()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.origin().ascii_serialization())
}

fn enabled(cfg: &AppConfig) -> OAuthResult<String> {
    issuer(cfg).ok_or_else(|| oauth_error(Status::NotFound, "server_error"))
}

pub(crate) fn challenge(cfg: &AppConfig, invalid: bool) -> String {
    match (issuer(cfg), invalid) {
        (Some(issuer), invalid) => {
            let error = if invalid {
                ", error=\"invalid_token\""
            } else {
                ""
            };
            format!(
                "Bearer resource_metadata=\"{issuer}{RESOURCE_METADATA}\", scope=\"{SCOPE}\"{error}"
            )
        }
        (None, true) => "Bearer error=\"invalid_token\"".into(),
        (None, false) => "Bearer".into(),
    }
}

#[get("/.well-known/oauth-protected-resource/mcp")]
fn resource_metadata(cfg: &State<AppConfig>) -> OAuthResult<Json<Value>> {
    let issuer = enabled(cfg)?;
    Ok(Json(json!({
        "resource": format!("{issuer}/mcp"),
        "authorization_servers": [issuer],
        "bearer_methods_supported": ["header"],
        "scopes_supported": [SCOPE]
    })))
}

#[get("/.well-known/oauth-protected-resource")]
fn root_resource_metadata(cfg: &State<AppConfig>) -> OAuthResult<Json<Value>> {
    resource_metadata(cfg)
}

#[get("/.well-known/oauth-authorization-server")]
fn server_metadata(cfg: &State<AppConfig>) -> OAuthResult<Json<Value>> {
    let issuer = enabled(cfg)?;
    Ok(Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/authorize"),
        "token_endpoint": format!("{issuer}/oauth/token"),
        "registration_endpoint": format!("{issuer}/oauth/register"),
        "revocation_endpoint": format!("{issuer}/oauth/revoke"),
        "token_endpoint_auth_methods_supported": ["none"],
        "revocation_endpoint_auth_methods_supported": ["none"],
        "code_challenge_methods_supported": ["S256"],
        "response_types_supported": ["code"],
        "grant_types_supported": GRANT_TYPES,
        "scopes_supported": [SCOPE],
        "authorization_response_iss_parameter_supported": true
    })))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RedirectPolicy {
    Trusted,
    Dynamic,
}

fn redirect_policy(uri: &str, cfg: &AppConfig) -> Option<RedirectPolicy> {
    let (scheme, _) = uri.split_once("://")?;
    let url = Url::parse(uri).ok()?;
    if uri.len() > 1024
        || !uri.is_ascii()
        || uri
            .bytes()
            .any(|b| b.is_ascii_control() || matches!(b, b' ' | b'\\'))
        || !scheme.eq_ignore_ascii_case(url.scheme())
        || url.host().is_none()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url
            .query_pairs()
            .any(|(key, _)| matches!(key.as_ref(), "code" | "state" | "error" | "iss"))
    {
        return None;
    }
    let secure = url.scheme() == "https"
        || (url.scheme() == "http"
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")));
    if !secure {
        return None;
    }
    let chatgpt = url.scheme() == "https"
        && url.host_str() == Some("chatgpt.com")
        && url.port().is_none()
        && url.query().is_none()
        && (url.path() == "/connector_platform_oauth_redirect"
            || url
                .path()
                .strip_prefix("/connector/oauth/")
                .is_some_and(|id| {
                    !id.is_empty()
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                }));
    if chatgpt
        || cfg
            .mcp_oauth_redirect_uris
            .iter()
            .any(|allowed| allowed == uri)
    {
        Some(RedirectPolicy::Trusted)
    } else {
        cfg.mcp_oauth_allow_dynamic_redirects
            .then_some(RedirectPolicy::Dynamic)
    }
}

#[derive(Deserialize)]
struct Registration {
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
    scope: Option<String>,
}

fn scope_allowed(scope: Option<&str>) -> bool {
    scope.is_none_or(|scope| scope == SCOPE)
}

#[post("/oauth/register", format = "json", data = "<input>")]
async fn register(
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    log: &AuthLog,
    input: Result<Json<Registration>, rocket::serde::json::Error<'_>>,
) -> OAuthResult<Custom<Json<Value>>> {
    enabled(cfg)?;
    let input = input
        .map_err(|_| oauth_error(Status::BadRequest, "invalid_client_metadata"))?
        .into_inner();
    if input.redirect_uris.is_empty() || input.redirect_uris.len() > 8 {
        log.reason("invalid_redirect_count");
        return Err(oauth_error(Status::BadRequest, "invalid_redirect_uri"));
    }
    log.registered_callbacks(&input.redirect_uris);
    if !input
        .redirect_uris
        .iter()
        .all(|uri| redirect_policy(uri, cfg).is_some())
    {
        return Err(oauth_error(Status::BadRequest, "invalid_redirect_uri"));
    }
    let grants = input
        .grant_types
        .unwrap_or_else(|| vec!["authorization_code".into()]);
    let invalid_metadata = if input
        .token_endpoint_auth_method
        .as_deref()
        .is_some_and(|method| method != "none")
    {
        Some("unsupported_client_auth_method")
    } else if input
        .response_types
        .as_deref()
        .is_some_and(|types| types != ["code"])
    {
        Some("unsupported_response_types")
    } else if !grants.iter().any(|grant| grant == "authorization_code")
        || !grants
            .iter()
            .all(|grant| GRANT_TYPES.contains(&grant.as_str()))
    {
        Some("invalid_grant_types")
    } else if !scope_allowed(input.scope.as_deref()) {
        Some("invalid_scope")
    } else {
        None
    };
    if let Some(reason) = invalid_metadata {
        log.reason(reason);
        return Err(oauth_error(Status::BadRequest, "invalid_client_metadata"));
    }
    let id = random().map_err(internal)?;
    let redirects = serde_json::to_string(&input.redirect_uris).map_err(internal)?;
    db.execute_raw(sql(
        db,
        "INSERT INTO mcp_oauth_clients (id,redirect_uris,refresh_enabled) VALUES (?,?,?)",
        [
            id.clone().into(),
            redirects.into(),
            grants.iter().any(|grant| grant == "refresh_token").into(),
        ],
    ))
    .await
    .map_err(internal)?;
    log.client(&id);
    log.reason("registered");
    Ok(Custom(
        Status::Created,
        Json(json!({
            "client_id": id, "redirect_uris": input.redirect_uris,
            "token_endpoint_auth_method": "none", "grant_types": grants,
            "response_types": ["code"], "scope": SCOPE
        })),
    ))
}

#[derive(FromForm)]
struct Authorization<'r> {
    client_id: &'r str,
    redirect_uri: &'r str,
    response_type: &'r str,
    code_challenge: &'r str,
    code_challenge_method: &'r str,
    resource: Vec<&'r str>,
    state: Option<&'r str>,
    scope: Option<&'r str>,
}

fn authorization_redirect(
    uri: &str,
    issuer: &str,
    state: Option<&str>,
    parameter: (&str, &str),
) -> Result<Redirect> {
    let mut redirect = Url::parse(uri)?;
    {
        let mut query = redirect.query_pairs_mut();
        query
            .append_pair(parameter.0, parameter.1)
            .append_pair("iss", issuer);
        if let Some(state) = state {
            query.append_pair("state", state);
        }
    }
    Ok(Redirect::to(redirect.to_string()))
}

#[get("/oauth/authorize?<input..>")]
async fn authorize(
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    jar: &CookieJar<'_>,
    log: &AuthLog,
    input: form::Result<'_, Authorization<'_>>,
) -> OAuthResult<Redirect> {
    let issuer = enabled(cfg)?;
    let input = input.map_err(|_| oauth_error(Status::BadRequest, "invalid_request"))?;
    log.client(input.client_id);
    log.callback(input.redirect_uri);
    let redirects = db
        .query_one_raw(sql(
            db,
            "SELECT redirect_uris FROM mcp_oauth_clients WHERE id=?",
            [input.client_id.into()],
        ))
        .await
        .map_err(internal)?
        .ok_or_else(|| oauth_error(Status::BadRequest, "invalid_client"))?;
    let registered: String = redirects.try_get("", "redirect_uris").map_err(internal)?;
    let registered: Vec<String> = serde_json::from_str(&registered).map_err(internal)?;
    let Some(policy) = redirect_policy(input.redirect_uri, cfg) else {
        log.reason("redirect_not_allowed");
        return Err(oauth_error(Status::BadRequest, "invalid_request"));
    };
    if !registered.iter().any(|uri| uri == input.redirect_uri) {
        log.reason("redirect_not_registered");
        return Err(oauth_error(Status::BadRequest, "invalid_request"));
    }
    if input.state.is_some_and(|state| state.len() > 1024) {
        return Err(oauth_error(Status::BadRequest, "invalid_request"));
    }
    let resource = format!("{issuer}/mcp");
    let error = if input.response_type != "code" {
        Some("unsupported_response_type")
    } else if input.code_challenge_method != "S256"
        || input.code_challenge.len() != 43
        || !URL_SAFE_NO_PAD
            .decode(input.code_challenge)
            .is_ok_and(|bytes| bytes.len() == 32)
    {
        Some("invalid_request")
    } else if input.resource != [resource.as_str()] {
        Some("invalid_target")
    } else if !scope_allowed(input.scope) {
        Some("invalid_scope")
    } else {
        None
    };
    if let Some(error) = error {
        // 동적으로 등록한 외부 주소로는 승인 화면에서 사용자가 선택한 뒤에만 이동한다.
        if policy == RedirectPolicy::Dynamic {
            return Err(oauth_error(Status::BadRequest, error));
        }
        log.oauth_error.get_or_init(|| error);
        return authorization_redirect(input.redirect_uri, &issuer, input.state, ("error", error))
            .map_err(internal);
    }
    let pending = random().map_err(internal)?;
    db.execute_raw(sql(
        db,
        "DELETE FROM mcp_oauth_requests WHERE expires<=?",
        [now().into()],
    ))
    .await
    .map_err(internal)?;
    db.execute_raw(sql(db,
        "INSERT INTO mcp_oauth_requests (request_hash,client_id,redirect_uri,state,challenge,resource,expires)
         VALUES (?,?,?,?,?,?,?)",
        [hash(&pending).into(), input.client_id.into(), input.redirect_uri.into(), input.state.into(),
         input.code_challenge.into(), resource.into(), (now() + REQUEST_LIFETIME).into()],
    )).await.map_err(internal)?;
    jar.add(auth::cookie(PENDING_COOKIE, pending, cfg, REQUEST_LIFETIME));
    Ok(Redirect::to("/oauth/consent"))
}

struct Pending {
    cookie: String,
    redirect: String,
    policy: RedirectPolicy,
    state: Option<String>,
}

async fn pending(
    cfg: &AppConfig,
    db: &DatabaseConnection,
    jar: &CookieJar<'_>,
) -> OAuthResult<Pending> {
    let issuer = enabled(cfg)?;
    let cookie = jar
        .get(PENDING_COOKIE)
        .ok_or_else(|| oauth_error(Status::BadRequest, "invalid_request"))?;
    let row = db
        .query_one_raw(sql(
            db,
            "SELECT redirect_uri,state FROM mcp_oauth_requests
         WHERE request_hash=? AND resource=? AND code_hash IS NULL AND expires>?",
            [
                hash(cookie.value()).into(),
                format!("{issuer}/mcp").into(),
                now().into(),
            ],
        ))
        .await
        .map_err(internal)?
        .ok_or_else(|| oauth_error(Status::BadRequest, "invalid_request"))?;
    let redirect: String = row.try_get("", "redirect_uri").map_err(internal)?;
    let policy = redirect_policy(&redirect, cfg)
        .ok_or_else(|| oauth_error(Status::BadRequest, "invalid_request"))?;
    Ok(Pending {
        cookie: cookie.value().to_owned(),
        redirect,
        policy,
        state: row.try_get("", "state").map_err(internal)?,
    })
}

#[get("/oauth/consent")]
async fn consent(
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    jar: &CookieJar<'_>,
    user: Option<User>,
) -> OAuthResult<std::result::Result<RawHtml<String>, Redirect>> {
    let request = pending(cfg, db, jar).await?;
    let Some(user) = user else {
        return Ok(Err(Redirect::to("/api/auth/google?mcp=true")));
    };
    let client = Url::parse(&request.redirect).map_err(internal)?;
    let origin = client.origin().ascii_serialization();
    let callback = escape_html(&request.redirect);
    let email = escape_html(&user.email);
    let csrf = request.cookie; // 서버가 발급한 base64url 문자열
    Ok(Ok(RawHtml(format!(
        r#"<!doctype html>
<html lang="ko"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>MCP 연결 승인</title>
<body><main><h1>MCP 연결 승인</h1>
<p><strong>{origin}</strong>에서 <strong>{email}</strong> 계정의 포트폴리오 도구에 연결을 요청했습니다.</p>
<p>연결을 요청한 에이전트의 콜백 주소를 확인하세요. <code>{callback}</code></p>
<p>연결하면 이 계정의 포트폴리오를 조회하고 종목·전략·설정을 변경할 수 있습니다.</p>
<form method="post" action="/oauth/consent">
<input type="hidden" name="csrf" value="{csrf}">
<p><label><input type="checkbox" name="family_read" value="true"> 이 연결에서 가족 전체 보유 수량과 포트폴리오 요약도 조회하도록 허용합니다. (선택)</label></p>
<p>가족 조회에는 본인이 포함되며, 다른 구성원의 계좌번호·전략·메모는 제공되지 않습니다.</p>
<button name="approve" value="true">연결 승인</button>
<button name="approve" value="false">취소</button>
</form></main></body></html>"#
    ))))
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[derive(FromForm)]
struct Consent<'r> {
    csrf: &'r str,
    approve: bool,
    family_read: Option<bool>,
}

#[post(
    "/oauth/consent",
    format = "application/x-www-form-urlencoded",
    data = "<input>"
)]
async fn submit_consent(
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    jar: &CookieJar<'_>,
    user: User,
    log: &AuthLog,
    input: Form<Consent<'_>>,
) -> OAuthResult<Redirect> {
    let request = pending(cfg, db, jar).await?;
    if input.csrf != request.cookie {
        log.reason("csrf_mismatch");
        return Err(oauth_error(Status::Forbidden, "invalid_request"));
    }
    if !input.approve {
        log.reason("consent_declined");
        return deny(cfg, db, jar, request, true).await;
    }
    let issuer = enabled(cfg)?;
    let code = random().map_err(internal)?;
    let updated = db
        .execute_raw(sql(
            db,
            "UPDATE mcp_oauth_requests SET code_hash=?,user_id=?,family_read=?,expires=?
         WHERE request_hash=? AND code_hash IS NULL AND expires>?",
            [
                hash(&code).into(),
                user.id.into(),
                input.family_read.unwrap_or(false).into(),
                (now() + CODE_LIFETIME).into(),
                hash(&request.cookie).into(),
                now().into(),
            ],
        ))
        .await
        .map_err(internal)?;
    if updated.rows_affected() != 1 {
        return Err(oauth_error(Status::BadRequest, "invalid_request"));
    }
    jar.remove(Cookie::build(PENDING_COOKIE).path("/"));
    authorization_redirect(
        &request.redirect,
        &issuer,
        request.state.as_deref(),
        ("code", &code),
    )
    .map_err(internal)
}

async fn deny(
    cfg: &AppConfig,
    db: &DatabaseConnection,
    jar: &CookieJar<'_>,
    request: Pending,
    notify_client: bool,
) -> OAuthResult<Redirect> {
    let issuer = enabled(cfg)?;
    let removed = db.execute_raw(sql(db,
        "DELETE FROM mcp_oauth_requests WHERE request_hash=? AND code_hash IS NULL AND expires>?",
        [hash(&request.cookie).into(), now().into()],
    )).await.map_err(internal)?;
    if removed.rows_affected() != 1 {
        return Err(oauth_error(Status::BadRequest, "invalid_request"));
    }
    jar.remove(Cookie::build(PENDING_COOKIE).path("/"));
    if !notify_client {
        return Ok(Redirect::to("/?signin=cancelled"));
    }
    authorization_redirect(
        &request.redirect,
        &issuer,
        request.state.as_deref(),
        ("error", "access_denied"),
    )
    .map_err(internal)
}

pub(crate) async fn cancel_login(
    cfg: &AppConfig,
    db: &DatabaseConnection,
    jar: &CookieJar<'_>,
) -> std::result::Result<Redirect, HttpError> {
    let result = async {
        let request = pending(cfg, db, jar).await?;
        let notify_client = request.policy == RedirectPolicy::Trusted;
        deny(cfg, db, jar, request, notify_client).await
    }
    .await;
    result.map_err(|error| (error.0, "MCP 연결을 다시 시작하세요".into()))
}

#[derive(FromForm)]
struct TokenRequest<'r> {
    grant_type: &'r str,
    client_id: &'r str,
    resource: Vec<&'r str>,
    code: Option<&'r str>,
    redirect_uri: Option<&'r str>,
    code_verifier: Option<&'r str>,
    refresh_token: Option<&'r str>,
    scope: Option<&'r str>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct RefreshKey {
    token_hash: String,
    client_id: String,
}

#[derive(Clone, Default)]
pub(crate) struct RefreshRequests(Arc<Mutex<HashMap<RefreshKey, Weak<PendingRefresh>>>>);

struct PendingRefresh {
    requests: RefreshRequests,
    key: RefreshKey,
    grant: AsyncMutex<Option<String>>,
}

impl RefreshRequests {
    fn join(&self, key: RefreshKey) -> Arc<PendingRefresh> {
        let mut requests = self.0.lock().unwrap();
        if let Some(pending) = requests.get(&key).and_then(Weak::upgrade) {
            return pending;
        }
        let pending = Arc::new(PendingRefresh {
            requests: self.clone(),
            key,
            grant: AsyncMutex::default(),
        });
        requests.insert(pending.key.clone(), Arc::downgrade(&pending));
        pending
    }
}

impl PendingRefresh {
    fn unregister(&self) {
        let mut requests = self.requests.0.lock().unwrap();
        if requests.get(&self.key).is_some_and(|pending| std::ptr::eq(pending.as_ptr(), self)) {
            requests.remove(&self.key);
        }
    }
}

impl Drop for PendingRefresh {
    fn drop(&mut self) {
        self.unregister();
    }
}

struct Tokens {
    access: String,
    refresh: String,
}

impl Tokens {
    fn new() -> OAuthResult<Self> {
        Ok(Self {
            access: format!("stock_at_{}", random().map_err(internal)?),
            refresh: format!("stock_rt_{}", random().map_err(internal)?),
        })
    }

    fn response(self, expires_in: i64, refresh_enabled: bool) -> Json<Value> {
        let mut body = json!({
            "access_token": self.access, "token_type": "Bearer",
            "expires_in": expires_in, "scope": SCOPE
        });
        if refresh_enabled {
            body["refresh_token"] = json!(self.refresh);
        }
        Json(body)
    }
}

fn invalid_grant() -> OAuthError {
    oauth_error(Status::BadRequest, "invalid_grant")
}

fn valid_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~'))
}

#[post(
    "/oauth/token",
    format = "application/x-www-form-urlencoded",
    data = "<input>"
)]
async fn token(
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    refresh_requests: &State<RefreshRequests>,
    log: &AuthLog,
    input: Result<Form<TokenRequest<'_>>, form::Errors<'_>>,
) -> OAuthResult<Json<Value>> {
    let issuer = enabled(cfg)?;
    let input = input.map_err(|_| {
        log.reason("malformed_token_request");
        oauth_error(Status::BadRequest, "invalid_request")
    })?;
    log.client(input.client_id);
    log.grant_type.get_or_init(|| match input.grant_type {
        "authorization_code" => "authorization_code",
        "refresh_token" => "refresh_token",
        _ => "other",
    });
    let resource = format!("{issuer}/mcp");
    if !scope_allowed(input.scope) {
        return Err(oauth_error(Status::BadRequest, "invalid_scope"));
    }
    match input.grant_type {
        "authorization_code" if input.resource == [resource.as_str()] => {
            exchange_code(cfg, db, &resource, &input, log).await
        }
        "refresh_token" if input.resource.is_empty() || input.resource == [resource.as_str()] => {
            refresh(db, refresh_requests, &resource, &input, log).await
        }
        "authorization_code" | "refresh_token" => {
            Err(oauth_error(Status::BadRequest, "invalid_target"))
        }
        _ => Err(oauth_error(Status::BadRequest, "unsupported_grant_type")),
    }
}

async fn exchange_code(
    cfg: &AppConfig,
    db: &DatabaseConnection,
    resource: &str,
    input: &TokenRequest<'_>,
    log: &AuthLog,
) -> OAuthResult<Json<Value>> {
    let (Some(code), Some(redirect), Some(verifier)) =
        (input.code, input.redirect_uri, input.code_verifier)
    else {
        log.reason("missing_code_exchange_fields");
        return Err(oauth_error(Status::BadRequest, "invalid_request"));
    };
    log.callback(redirect);
    if !valid_verifier(verifier) || redirect_policy(redirect, cfg).is_none() {
        log.reason("invalid_verifier_or_redirect");
        return Err(invalid_grant());
    }

    let code_hash = hash(code);
    log.grant(&code_hash);
    let at = now();
    let tokens = Tokens::new()?;
    db.execute_raw(sql(
        db,
        "DELETE FROM mcp_oauth_tokens WHERE refresh_expires<=?",
        [at.into()],
    ))
    .await
    .map_err(internal)?;
    let txn = db.begin().await.map_err(internal)?;
    let code_binding = [
        code_hash.clone().into(),
        input.client_id.into(),
        redirect.into(),
        hash(verifier).into(),
        resource.into(),
        at.into(),
    ];
    // 코드 사용 표시와 토큰 발급을 함께 커밋한다. 첫 쿼리에서 코드를 잠근다.
    let consumed = txn.execute_raw(sql(db,
        "UPDATE mcp_oauth_requests SET used=TRUE
         WHERE code_hash=? AND client_id=? AND redirect_uri=? AND challenge=? AND resource=? AND expires>? AND used=FALSE",
        code_binding.clone(),
    )).await.map_err(internal)?;
    if consumed.rows_affected() != 1 {
        let removed = txn.execute_raw(sql(db,
            "DELETE FROM mcp_oauth_tokens WHERE grant_id IN (
                SELECT code_hash FROM mcp_oauth_requests WHERE code_hash=? AND client_id=? AND redirect_uri=?
                AND challenge=? AND resource=? AND expires>? AND used=TRUE
            )",
            code_binding,
        )).await.map_err(internal)?;
        txn.commit().await.map_err(internal)?;
        log.reason(if removed.rows_affected() > 0 {
            "code_reused_grant_revoked"
        } else {
            "code_invalid_expired_or_unbound"
        });
        return Err(invalid_grant());
    }
    let client = txn
        .query_one_raw(sql(
            db,
            "SELECT refresh_enabled FROM mcp_oauth_clients WHERE id=?",
            [input.client_id.into()],
        ))
        .await
        .map_err(internal)?
        .ok_or_else(invalid_grant)?;
    let refresh_enabled: bool = client.try_get("", "refresh_enabled").map_err(internal)?;
    let refresh_lifetime = if refresh_enabled {
        REFRESH_LIFETIME
    } else {
        ACCESS_LIFETIME
    };
    txn.execute_raw(sql(db,
        "INSERT INTO mcp_oauth_tokens
            (refresh_hash,access_hash,grant_id,client_id,user_id,resource,access_expires,refresh_expires,family_read)
         SELECT ?,?,code_hash,client_id,user_id,resource,?,?,family_read FROM mcp_oauth_requests WHERE code_hash=?",
        [hash(&tokens.refresh).into(), hash(&tokens.access).into(), (at + ACCESS_LIFETIME).into(),
         (at + refresh_lifetime).into(), code_hash.into()],
    )).await.map_err(internal)?;
    txn.commit().await.map_err(internal)?;
    log.access_expires.get_or_init(|| at + ACCESS_LIFETIME);
    if refresh_enabled {
        log.refresh_expires.get_or_init(|| at + refresh_lifetime);
        log.reason("issued");
    } else {
        log.reason("issued_without_refresh");
    }
    Ok(tokens.response(ACCESS_LIFETIME, refresh_enabled))
}

async fn refresh(
    db: &DatabaseConnection,
    requests: &RefreshRequests,
    resource: &str,
    input: &TokenRequest<'_>,
    log: &AuthLog,
) -> OAuthResult<Json<Value>> {
    let old = hash(input.refresh_token.ok_or_else(|| {
        log.reason("missing_refresh_token");
        oauth_error(Status::BadRequest, "invalid_request")
    })?);
    // 범위와 리소스를 확인한 요청을 DB 대기 전에 등록한다. 대기 요청에는 연결 ID만 전달한다.
    let pending = requests.join(RefreshKey { token_hash: old, client_id: input.client_id.to_owned() });
    let mut grant = pending.grant.lock().await;
    if let Some(grant_id) = grant.as_deref() {
        log.grant(grant_id);
        log.reason("refresh_conflict");
        return Err(oauth_error(Status::BadRequest, "refresh_conflict"));
    }
    let (tokens, grant_id) = rotate_refresh(db, resource, &pending.key, log).await?;
    // 이미 등록한 요청만 갱신 결과를 확인한다. 이후 요청은 DB에서 재사용 여부를 확인한다.
    pending.unregister();
    *grant = Some(grant_id);
    Ok(tokens)
}

async fn rotate_refresh(
    db: &DatabaseConnection,
    resource: &str,
    key: &RefreshKey,
    log: &AuthLog,
) -> OAuthResult<(Json<Value>, String)> {
    let old = key.token_hash.as_str();
    let client_id = key.client_id.as_str();
    let at = now();
    let tokens = Tokens::new()?;
    let txn = db.begin().await.map_err(internal)?;
    let rotated = txn
        .execute_raw(sql(
            db,
            "UPDATE mcp_oauth_tokens SET used=TRUE
         WHERE refresh_hash=? AND client_id=? AND resource=? AND refresh_expires>? AND used=FALSE",
            [
                old.into(),
                client_id.into(),
                resource.into(),
                at.into(),
            ],
        ))
        .await
        .map_err(internal)?;
    let previous = txn
        .query_one_raw(sql(
            db,
            "SELECT t.grant_id,t.refresh_expires,t.used,t.client_id=? AS client_matches,
                    t.resource=? AS resource_matches,c.redirect_uris
             FROM mcp_oauth_tokens t JOIN mcp_oauth_clients c ON c.id=t.client_id WHERE t.refresh_hash=?",
            [client_id.into(), resource.into(), old.into()],
        ))
        .await
        .map_err(internal)?
        .ok_or_else(|| {
            log.reason("refresh_token_unknown");
            invalid_grant()
        })?;
    let grant: String = previous.try_get("", "grant_id").map_err(internal)?;
    let expires: i64 = previous.try_get("", "refresh_expires").map_err(internal)?;
    if let Ok(uris) = previous.try_get::<String>("", "redirect_uris")
        && let Ok(uris) = serde_json::from_str::<Vec<String>>(&uris)
    {
        log.registered_callbacks(&uris);
    }
    log.grant(&grant);
    log.refresh_expires.get_or_init(|| expires);
    if rotated.rows_affected() == 0 {
        let reason = if !previous
            .try_get::<bool>("", "client_matches")
            .map_err(internal)?
        {
            Some("refresh_client_mismatch")
        } else if !previous
            .try_get::<bool>("", "resource_matches")
            .map_err(internal)?
        {
            Some("refresh_resource_mismatch")
        } else if expires <= at {
            Some("refresh_token_expired")
        } else if !previous.try_get::<bool>("", "used").map_err(internal)? {
            Some("refresh_token_unavailable")
        } else {
            None
        };
        if let Some(reason) = reason {
            log.reason(reason);
            return Err(invalid_grant());
        }
        // 사용한 갱신 토큰이 다시 제출되면 같은 연결에서 발급된 토큰을 모두 폐기한다.
        txn.execute_raw(sql(
            db,
            "DELETE FROM mcp_oauth_tokens WHERE grant_id=?",
            [grant.into()],
        ))
        .await
        .map_err(internal)?;
        txn.commit().await.map_err(internal)?;
        log.reason("refresh_reused_grant_revoked");
        return Err(invalid_grant());
    }
    let access_expires = (at + ACCESS_LIFETIME).min(expires);
    txn.execute_raw(sql(db,
        "INSERT INTO mcp_oauth_tokens
            (refresh_hash,access_hash,grant_id,client_id,user_id,resource,access_expires,refresh_expires,family_read)
         SELECT ?,?,grant_id,client_id,user_id,resource,?,refresh_expires,family_read FROM mcp_oauth_tokens WHERE refresh_hash=?",
        [hash(&tokens.refresh).into(), hash(&tokens.access).into(), access_expires.into(), old.into()],
    )).await.map_err(internal)?;
    txn.commit().await.map_err(internal)?;
    log.access_expires.get_or_init(|| access_expires);
    log.reason("rotated");
    Ok((tokens.response(access_expires - at, true), grant))
}

#[derive(FromForm)]
struct Revocation<'r> {
    token: &'r str,
    client_id: &'r str,
}

#[post(
    "/oauth/revoke",
    format = "application/x-www-form-urlencoded",
    data = "<input>"
)]
async fn revoke(
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    log: &AuthLog,
    input: Form<Revocation<'_>>,
) -> OAuthResult<Status> {
    let issuer = enabled(cfg)?;
    log.client(input.client_id);
    let token = hash(input.token);
    let row = db.query_one_raw(sql(db,
        "SELECT grant_id FROM mcp_oauth_tokens WHERE (refresh_hash=? OR access_hash=?) AND client_id=? AND resource=?",
        [token.clone().into(), token.into(), input.client_id.into(), format!("{issuer}/mcp").into()],
    )).await.map_err(internal)?;
    if let Some(row) = row {
        let grant: String = row.try_get("", "grant_id").map_err(internal)?;
        log.grant(&grant);
        db.execute_raw(sql(
            db,
            "DELETE FROM mcp_oauth_tokens WHERE grant_id=?",
            [grant.into()],
        ))
        .await
        .map_err(internal)?;
        log.reason("revoked");
    } else {
        log.reason("token_unknown_or_unbound");
    }
    Ok(Status::Ok)
}

pub(crate) async fn user(
    cfg: &AppConfig,
    db: &DatabaseConnection,
    token: &str,
    log: &AuthLog,
) -> Result<Option<auth::McpIdentity>> {
    let Some(issuer) = issuer(cfg) else {
        log.reason("oauth_disabled");
        return Ok(None);
    };
    let at = now();
    let row = db.query_one_raw(sql(
        db,
        "SELECT u.*,p.id AS portfolio_id,t.family_read,t.client_id,t.grant_id,t.access_expires,t.used,t.resource=? AS resource_matches
         FROM mcp_oauth_tokens t JOIN users u ON u.id=t.user_id
         JOIN portfolios p ON p.user_id=u.id
         WHERE t.access_hash=?",
        [format!("{issuer}/mcp").into(), hash(token).into()],
    )).await?;
    let Some(row) = row else {
        log.reason("access_token_unknown");
        return Ok(None);
    };
    let expires: i64 = row.try_get("", "access_expires")?;
    let reason = if !row.try_get::<bool>("", "resource_matches")? {
        "access_resource_mismatch"
    } else if row.try_get::<bool>("", "used")? {
        "access_token_rotated"
    } else if expires <= at {
        "access_token_expired"
    } else {
        return Ok(Some(auth::McpIdentity::from_row(row)?));
    };
    log.reason(reason);
    log.client(&row.try_get::<String>("", "client_id")?);
    log.grant(&row.try_get::<String>("", "grant_id")?);
    log.access_expires.get_or_init(|| expires);
    Ok(None)
}

pub(crate) fn routes() -> Vec<Route> {
    routes![
        resource_metadata,
        root_resource_metadata,
        server_metadata,
        register,
        authorize,
        consent,
        submit_consent,
        token,
        revoke
    ]
}
