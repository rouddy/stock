//! Google 로그인, 서버 세션, 수락 기반 가족 초대.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use rocket::http::{Cookie, CookieJar, Method, SameSite, Status};
use rocket::request::{self, FromRequest, Outcome};
use rocket::response::Redirect;
use rocket::serde::json::{Json, Value, json};
use rocket::time::Duration;
use rocket::{Request, Route, State, delete, get, post, routes};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, QueryResult, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};

use crate::web::AppConfig;

pub type HttpError = (Status, String);
const SESSION: &str = "portfolio_session";
const FLOW: &str = "portfolio_google_flow";
const WEEK: i64 = 7 * 86400;

pub fn internal(error: impl std::fmt::Display) -> HttpError {
    eprintln!("[포트폴리오] {error}");
    (Status::InternalServerError, "요청을 처리할 수 없습니다".into())
}

pub fn sql<const N: usize>(db: &DatabaseConnection, query: &str, args: [sea_orm::Value; N]) -> Statement {
    Statement::from_sql_and_values(db.get_database_backend(), query, args)
}

#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: i64,
    pub email: String,
    pub parent_id: Option<i64>,
    #[serde(skip)]
    pub portfolio_id: i64,
    #[serde(skip)]
    pub portfolio_key: String,
}

impl User {
    /// 가족 대표 여부와 기존 원장의 소유권은 시스템 관리 권한을 부여하지 않는다.
    pub fn is_system_admin(&self, cfg: &AppConfig) -> bool {
        cfg.system_admin_email.as_deref().is_some_and(|email| {
            !email.trim().is_empty() && self.email.eq_ignore_ascii_case(email.trim())
        })
    }

    pub fn from_row(row: QueryResult) -> Result<Self> {
        Ok(Self {
            id: row.try_get("", "id")?,
            email: row.try_get("", "email")?,
            parent_id: row.try_get("", "parent_id")?,
            portfolio_id: row.try_get("", "portfolio_id")?,
            portfolio_key: row.try_get("", "portfolio_key")?,
        })
    }
}

pub struct SystemAdmin(pub User);

#[rocket::async_trait]
impl<'r> FromRequest<'r> for SystemAdmin {
    type Error = String;
    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        let cfg = req.rocket().state::<AppConfig>().unwrap();
        match req.guard::<User>().await {
            Outcome::Success(user) if user.is_system_admin(cfg) => Outcome::Success(Self(user)),
            Outcome::Success(_) => Outcome::Error((Status::Forbidden, "시스템 관리자만 접근할 수 있습니다".into())),
            Outcome::Error(err) => Outcome::Error(err),
            Outcome::Forward(status) => Outcome::Forward(status),
        }
    }
}

#[rocket::async_trait]
impl<'r> FromRequest<'r> for User {
    type Error = String;
    async fn from_request(req: &'r Request<'_>) -> request::Outcome<Self, Self::Error> {
        let cfg = req.rocket().state::<AppConfig>().unwrap();
        if req.method() != Method::Get
            && req
                .headers()
                .get_one("Origin")
                .is_some_and(|origin| origin != cfg.public_url.trim_end_matches('/'))
        {
            return Outcome::Error((Status::Forbidden, "요청 출처가 일치하지 않습니다".into()));
        }
        let Some(cookie) = req.cookies().get(SESSION) else {
            return Outcome::Error((Status::Unauthorized, "로그인이 필요합니다".into()));
        };
        let db = req.rocket().state::<DatabaseConnection>().unwrap();
        match db.query_one_raw(sql(db,
            "SELECT u.*,p.id AS portfolio_id FROM sessions s JOIN users u ON u.id=s.user_id
             JOIN portfolios p ON p.user_id=u.id WHERE s.token_hash=? AND s.expires>?",
            [hash(cookie.value()).into(), chrono::Utc::now().timestamp().into()],
        )).await.map_err(anyhow::Error::from).and_then(|row| row.map(User::from_row).transpose()) {
            Ok(Some(user)) => Outcome::Success(user),
            Ok(None) => Outcome::Error((Status::Unauthorized, "다시 로그인하세요".into())),
            Err(e) => Outcome::Error(internal(e)),
        }
    }
}

pub(crate) fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("난수 생성 실패"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn hash(value: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, value.as_bytes()))
}

/// 로그인 세션과 별도로 각 MCP 연결 승인 시 선택한 권한을 사용한다.
pub struct McpIdentity {
    pub user: User,
    pub family_read: bool,
}

impl McpIdentity {
    pub fn from_row(row: QueryResult) -> Result<Self> {
        Ok(Self {
            family_read: row.try_get("", "family_read")?,
            user: User::from_row(row)?,
        })
    }
}

pub async fn mcp_user(db: &DatabaseConnection, token: &str) -> Result<Option<McpIdentity>> {
    db.query_one_raw(sql(db,
        "SELECT u.*,p.id AS portfolio_id,t.family_read FROM mcp_tokens t JOIN users u ON u.id=t.user_id
         JOIN portfolios p ON p.user_id=u.id WHERE t.token_hash=?",
        [hash(token).into()],
    ))
    .await?
    .map(McpIdentity::from_row)
    .transpose()
}

#[get("/auth/mcp-token")]
async fn mcp_token_status(user: User, db: &State<DatabaseConnection>) -> Result<Json<Value>, HttpError> {
    let row = db.query_one_raw(sql(db,
        "SELECT created_at, family_read FROM mcp_tokens WHERE user_id=?",
        [user.id.into()],
    )).await.map_err(internal)?;
    let created_at = row.as_ref().map(|r| r.try_get::<String>("", "created_at")).transpose().map_err(internal)?;
    let family_read = row.map(|r| r.try_get::<bool>("", "family_read")).transpose().map_err(internal)?.unwrap_or(false);
    Ok(Json(json!({ "created_at": created_at, "family_read": family_read })))
}

#[post("/auth/mcp-token?<family_read>")]
async fn issue_mcp_token(user: User, db: &State<DatabaseConnection>, family_read: Option<bool>) -> Result<Json<Value>, HttpError> {
    let family_read = family_read.unwrap_or(false);
    let token = format!("stock_{}", random().map_err(internal)?);
    let created_at = crate::ops::now();
    let txn = db.begin().await.map_err(internal)?;
    txn.execute_raw(sql(db, "DELETE FROM mcp_tokens WHERE user_id=?", [user.id.into()])).await.map_err(internal)?;
    txn.execute_raw(sql(db, "INSERT INTO mcp_tokens (user_id,token_hash,created_at,family_read) VALUES (?,?,?,?)",
        [user.id.into(), hash(&token).into(), created_at.clone().into(), family_read.into()])).await.map_err(internal)?;
    txn.commit().await.map_err(internal)?;
    Ok(Json(json!({ "token": token, "created_at": created_at, "family_read": family_read })))
}

#[delete("/auth/mcp-token")]
async fn revoke_mcp_token(user: User, db: &State<DatabaseConnection>) -> Result<Status, HttpError> {
    db.execute_raw(sql(db, "DELETE FROM mcp_tokens WHERE user_id=?", [user.id.into()]))
        .await.map_err(internal)?;
    Ok(Status::NoContent)
}

pub(crate) fn cookie(name: &'static str, value: String, cfg: &AppConfig, seconds: i64) -> Cookie<'static> {
    Cookie::build((name, value))
        .path("/")
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(cfg.public_url.starts_with("https://"))
        .max_age(Duration::seconds(seconds))
        .build()
}

fn callback(cfg: &AppConfig) -> String {
    format!("{}/api/auth/google/callback", cfg.public_url.trim_end_matches('/'))
}

pub(crate) fn configured(cfg: &AppConfig) -> bool {
    !cfg.google_client_id.trim().is_empty() && !cfg.google_client_secret.trim().is_empty()
}

#[get("/auth/google?<mcp>")]
fn google(cfg: &State<AppConfig>, jar: &CookieJar<'_>, mcp: Option<bool>) -> Result<Redirect, HttpError> {
    if !configured(cfg) {
        return Err((
            Status::ServiceUnavailable,
            "서버에 Google 로그인 정보를 설정하세요".into(),
        ));
    }
    let state = random().map_err(internal)?;
    let verifier = random().map_err(internal)?;
    let mut url = reqwest::Url::parse("https://accounts.google.com/o/oauth2/v2/auth").unwrap();
    url.query_pairs_mut().extend_pairs([
        ("client_id", cfg.google_client_id.as_str()),
        ("redirect_uri", &callback(cfg)),
        ("scope", "openid email"),
        ("response_type", "code"),
        ("state", &state),
        ("code_challenge", &hash(&verifier)),
        ("code_challenge_method", "S256"),
        ("prompt", "select_account"),
    ]);
    let mut flow = format!("{state}.{verifier}");
    if mcp == Some(true) {
        let pending = jar.get(crate::mcp_oauth::PENDING_COOKIE)
            .ok_or((Status::BadRequest, "MCP 연결을 다시 시작하세요".into()))?;
        flow.push('.');
        flow.push_str(&hash(pending.value()));
    }
    jar.add(cookie(FLOW, flow, cfg, 600));
    Ok(Redirect::to(url.to_string()))
}

#[derive(Deserialize)]
struct GoogleIdentity {
    sub: String,
    email: String,
    email_verified: bool,
}

pub struct Google {
    http: reqwest::Client,
    token_url: String,
    userinfo_url: String,
}

impl Default for Google {
    fn default() -> Self {
        Self {
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(12))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("Google HTTPS 클라이언트 생성"),
            token_url: "https://oauth2.googleapis.com/token".into(),
            userinfo_url: "https://openidconnect.googleapis.com/v1/userinfo".into(),
        }
    }
}

impl Google {
    async fn identity(&self, cfg: &AppConfig, code: &str, verifier: &str) -> Result<GoogleIdentity> {
        #[derive(Deserialize)]
        struct Token {
            access_token: String,
        }
        let token: Token = self
            .http
            .post(&self.token_url)
            .form(&[
                ("code", code),
                ("client_id", cfg.google_client_id.as_str()),
                ("client_secret", &cfg.google_client_secret),
                ("redirect_uri", &callback(cfg)),
                ("grant_type", "authorization_code"),
                ("code_verifier", verifier),
            ])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let identity: GoogleIdentity = self
            .http
            .get(&self.userinfo_url)
            .bearer_auth(token.access_token)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        ensure!(
            identity.email_verified && !identity.sub.is_empty() && !identity.email.is_empty(),
            "인증된 이메일이 필요합니다"
        );
        Ok(identity)
    }
}

pub(crate) async fn sign_in(
    db: &DatabaseConnection,
    cfg: &AppConfig,
    sub: &str,
    email: &str,
) -> Result<String> {
    let email = email.trim().to_ascii_lowercase();
    let legacy = cfg
        .legacy_owner_email
        .as_deref()
        .is_some_and(|owner| email.eq_ignore_ascii_case(owner.trim()));
    let session = random()?;
    let txn = db.begin().await?;
    // Match identity by Google subject only. A collision on email or legacy ownership
    // must never log the caller into the conflicting account.
    let insert = if db.get_database_backend() == DbBackend::MySql {
        "INSERT INTO users(google_sub,email,legacy) VALUES(?,?,?) ON DUPLICATE KEY UPDATE id=id"
    } else {
        "INSERT INTO users(google_sub,email,legacy) VALUES(?,?,?) ON CONFLICT(google_sub) DO NOTHING"
    };
    txn.execute_raw(sql(db, insert, [sub.into(), email.clone().into(), legacy.into()])).await?;
    txn.execute_raw(sql(db, "UPDATE users SET email=? WHERE google_sub=?", [email.into(), sub.into()])).await?;
    let row = txn.query_one_raw(sql(db, "SELECT id,legacy FROM users WHERE google_sub=?", [sub.into()]))
        .await?.context("사용자 생성 실패")?;
    let user_id: i64 = row.try_get("", "id")?;
    let legacy = row.try_get("", "legacy")?;
    // 사용자와 세션을 공개하기 전에 원장과 기본 분류를 준비한다.
    crate::portfolio_db::register(&txn, user_id, legacy).await?;
    txn.execute_raw(sql(db, "DELETE FROM sessions WHERE expires<=?", [chrono::Utc::now().timestamp().into()]))
        .await?;
    txn.execute_raw(sql(db,
        "INSERT INTO sessions(token_hash,user_id,expires) VALUES(?,?,?)",
        [hash(&session).into(), user_id.into(), (chrono::Utc::now().timestamp() + WEEK).into()],
    ))
    .await?;
    txn.commit().await?;
    Ok(session)
}

#[derive(rocket::form::FromForm)]
struct Callback<'r> {
    state: Option<&'r str>,
    code: Option<&'r str>,
    error: Option<&'r str>,
}

#[get("/auth/google/callback?<params..>")]
async fn google_callback(
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
    jar: &CookieJar<'_>,
    google: &State<Google>,
    params: Callback<'_>,
) -> Result<Redirect, HttpError> {
    let flow = jar.get(FLOW).and_then(|c| c.value().split_once('.'));
    let (expected, verifier) = flow.ok_or((Status::BadRequest, "로그인을 다시 시작하세요".into()))?;
    let (verifier, mcp_request) = match verifier.split_once('.') {
        Some((verifier, pending)) => (verifier, Some(pending)),
        None => (verifier, None),
    };
    if Some(expected) != params.state || !configured(cfg) {
        return Err((Status::BadRequest, "로그인 요청이 일치하지 않습니다".into()));
    }
    jar.remove(Cookie::build(FLOW).path("/"));
    if let Some(pending) = mcp_request
        && jar.get(crate::mcp_oauth::PENDING_COOKIE).is_none_or(|c| hash(c.value()) != pending)
    {
        return Err((Status::BadRequest, "MCP 연결을 다시 시작하세요".into()));
    }
    if params.error.is_some() {
        if mcp_request.is_some() {
            return crate::mcp_oauth::cancel_login(cfg, db, jar).await;
        }
        return Ok(Redirect::to("/?signin=cancelled"));
    }
    let code = params.code.ok_or((Status::BadRequest, "인증 코드가 없습니다".into()))?;
    let identity = google.identity(cfg, code, verifier).await.map_err(|_| {
        (
            Status::Unauthorized,
            "Google 계정을 확인할 수 없습니다. 다시 로그인하세요.".into(),
        )
    })?;
    let token = sign_in(db, cfg, &identity.sub, &identity.email)
        .await
        .map_err(internal)?;
    jar.add(cookie(SESSION, token, cfg, WEEK));
    Ok(Redirect::to(if mcp_request.is_some() { "/oauth/consent" } else { "/" }))
}

#[post("/auth/logout")]
async fn logout(_user: User, jar: &CookieJar<'_>, db: &State<DatabaseConnection>) -> Result<Status, HttpError> {
    if let Some(cookie) = jar.get(SESSION) {
        db.execute_raw(sql(db,
            "DELETE FROM sessions WHERE token_hash=?",
            [hash(cookie.value()).into()],
        ))
        .await
        .map_err(internal)?;
    }
    jar.remove(Cookie::build(SESSION).path("/"));
    Ok(Status::NoContent)
}

#[get("/auth/session")]
async fn session(
    user: Option<User>,
    cfg: &State<AppConfig>,
    db: &State<DatabaseConnection>,
) -> Result<Value, HttpError> {
    let Some(user) = user else {
        return Ok(
            json!({"user":null,"configured":configured(cfg),"login_url":format!("{}/api/auth/google",cfg.public_url.trim_end_matches('/'))}),
        );
    };
    let pending = db.query_all_raw(sql(db,
        "SELECT i.id,u.email FROM family_invitations i JOIN users u ON i.parent_id=u.id WHERE i.email=? AND i.expires>? AND u.parent_id IS NULL ORDER BY i.id",
        [user.email.clone().into(), chrono::Utc::now().timestamp().into()],
    )).await.map_err(internal)?;
    let mut invitations = Vec::new();
    for row in pending {
        invitations.push(json!({"id": row.try_get::<i64>("","id").map_err(internal)?,
            "from": row.try_get::<String>("","email").map_err(internal)?}));
    }
    let members = crate::family::members(&crate::portfolio_db::PortfolioDb::new(db.inner().clone(), user.portfolio_id))
        .await
        .map_err(internal)?;
    let mut sent = Vec::new();
    if user.parent_id.is_none() {
        let rows = db.query_all_raw(sql(db,
            "SELECT id,email FROM family_invitations WHERE parent_id=? AND expires>? ORDER BY id",
            [user.id.into(), chrono::Utc::now().timestamp().into()],
        )).await.map_err(internal)?;
        for row in rows {
            sent.push(json!({"id":row.try_get::<i64>("","id").map_err(internal)?,
                             "email":row.try_get::<String>("","email").map_err(internal)?}));
        }
    }
    Ok(json!({"user":user, "is_system_admin":user.is_system_admin(cfg),
        "members":members, "invitations":invitations, "sent_invitations":sent}))
}

#[derive(Deserialize)]
struct Invite {
    email: String,
}

#[post("/family/invitations", format = "json", data = "<input>")]
async fn invite(user: User, db: &State<DatabaseConnection>, input: Json<Invite>) -> Result<Status, HttpError> {
    let email = input.email.trim().to_ascii_lowercase();
    if email.len() > 254
        || !email
            .split_once('@')
            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
        || email.chars().any(char::is_whitespace)
        || email == user.email
    {
        return Err((Status::BadRequest, "초대할 사용자의 이메일을 확인하세요".into()));
    }
    let conflict = if db.get_database_backend() == DbBackend::MySql {
        "ON DUPLICATE KEY UPDATE expires=?"
    } else {
        "ON CONFLICT(parent_id,email) DO UPDATE SET expires=?"
    };
    let expires = chrono::Utc::now().timestamp() + WEEK;
    let query = format!("INSERT INTO family_invitations(parent_id,email,expires)
         SELECT id,?,? FROM users WHERE id=? AND parent_id IS NULL
         AND NOT EXISTS(SELECT 1 FROM users WHERE email=? AND (parent_id IS NOT NULL OR id IN (SELECT parent_id FROM users WHERE parent_id IS NOT NULL)))
         {conflict}");
    let result = db.execute_raw(sql(db, &query,
        [email.clone().into(), expires.into(), user.id.into(), email.into(), expires.into()],
    )).await.map_err(internal)?;
    if result.rows_affected() == 0 {
        return Err((Status::Conflict, "이미 가족에 속한 계정은 초대할 수 없습니다".into()));
    }
    Ok(Status::Created)
}

#[post("/family/invitations/<id>/accept")]
async fn accept(user: User, db: &State<DatabaseConnection>, id: i64) -> Result<Status, HttpError> {
    let txn = db.begin().await.map_err(internal)?;
    let update = if db.get_database_backend() == DbBackend::MySql {
        "UPDATE users child JOIN family_invitations i ON i.email=child.email
         JOIN users p ON p.id=i.parent_id LEFT JOIN users dependent ON dependent.parent_id=child.id
         SET child.parent_id=p.id WHERE child.id=? AND i.id=? AND i.expires>?
         AND child.parent_id IS NULL AND p.parent_id IS NULL AND child.id<>p.id AND dependent.id IS NULL"
    } else {
        "UPDATE users AS child SET parent_id=i.parent_id FROM family_invitations i JOIN users p ON p.id=i.parent_id
         WHERE child.id=? AND i.id=? AND i.email=child.email AND i.expires>?
         AND child.parent_id IS NULL AND p.parent_id IS NULL AND child.id<>p.id
         AND NOT EXISTS(SELECT 1 FROM users WHERE parent_id=child.id)"
    };
    let result = txn.execute_raw(sql(db, update,
            [user.id.into(), id.into(), chrono::Utc::now().timestamp().into()]))
        .await
        .map_err(internal)?;
    if result.rows_affected() != 1 {
        return Err((Status::Conflict, "수락할 수 없는 초대입니다".into()));
    }
    txn.execute_raw(sql(db,
        "DELETE FROM family_invitations WHERE parent_id=? OR email IN (
            ?, (SELECT p.email FROM users p JOIN users child ON child.parent_id=p.id WHERE child.id=?)
        )",
        [user.id.into(), user.email.into(), user.id.into()],
    ))
    .await
    .map_err(internal)?;
    txn.commit().await.map_err(internal)?;
    Ok(Status::NoContent)
}

/// 초대한 관리자는 취소할 수 있고, 받은 사람은 거절할 수 있다.
#[delete("/family/invitations/<id>")]
async fn cancel_invitation(user: User, db: &State<DatabaseConnection>, id: i64) -> Result<Status, HttpError> {
    let result = db.execute_raw(sql(db,
        "DELETE FROM family_invitations WHERE id=? AND (parent_id=? OR email=?)",
        [id.into(), user.id.into(), user.email.into()],
    )).await.map_err(internal)?;
    if result.rows_affected() != 1 {
        return Err((Status::NotFound, "처리할 수 있는 초대가 없습니다".into()));
    }
    Ok(Status::NoContent)
}

#[post("/family/leave")]
async fn leave(user: User, db: &State<DatabaseConnection>) -> Result<Status, HttpError> {
    let admin = user.parent_id.ok_or((Status::Conflict, "관리자는 먼저 다른 구성원에게 관리 권한을 이전하세요".into()))?;
    detach(db, admin, user.id).await
}

#[delete("/family/members/<id>")]
async fn remove_member(user: User, db: &State<DatabaseConnection>, id: i64) -> Result<Status, HttpError> {
    if user.parent_id.is_some() {
        return Err((Status::Forbidden, "가족 관리자만 구성원을 해제할 수 있습니다".into()));
    }
    detach(db, user.id, id).await
}

/// 잔고와 투자 전략은 보존한다. 소속이 끝난 연결에서 새 가족을 자동 조회하지 않도록 한다.
async fn detach(db: &DatabaseConnection, admin: i64, member: i64) -> Result<Status, HttpError> {
    let txn = db.begin().await.map_err(internal)?;
    // 같은 가족의 동시 탈퇴와 공유본 저장을 직렬화한다. 공유 시 begin_write도 같은 원장 행을 잠근다.
    for id in [admin, member] {
        txn.execute_raw(sql(db, "UPDATE portfolios SET id=id WHERE user_id=?", [id.into()]))
            .await.map_err(internal)?;
    }
    let result = txn.execute_raw(sql(db,
        "UPDATE users SET parent_id=NULL WHERE id=? AND parent_id=?",
        [member.into(), admin.into()],
    )).await.map_err(internal)?;
    if result.rows_affected() != 1 {
        return Err((Status::Conflict, "가족 구성이 변경되었습니다. 다시 확인하세요".into()));
    }
    let last = txn.query_one_raw(sql(db, "SELECT id FROM users WHERE parent_id=? LIMIT 1", [admin.into()]))
        .await.map_err(internal)?.is_none();
    for id in [Some(member), last.then_some(admin)].into_iter().flatten() {
        txn.execute_raw(sql(db, "DELETE FROM family_strategy_templates WHERE user_id=?", [id.into()]))
            .await.map_err(internal)?;
        for table in ["mcp_tokens", "mcp_oauth_requests", "mcp_oauth_tokens"] {
            let update = format!("UPDATE {table} SET family_read=FALSE WHERE user_id=? AND family_read=TRUE");
            txn.execute_raw(sql(db, &update, [id.into()])).await.map_err(internal)?;
        }
    }
    txn.commit().await.map_err(internal)?;
    Ok(Status::NoContent)
}

#[post("/family/transfer/<id>")]
async fn transfer(user: User, db: &State<DatabaseConnection>, id: i64) -> Result<Status, HttpError> {
    if user.parent_id.is_some() {
        return Err((Status::Forbidden, "가족 관리자만 관리 권한을 이전할 수 있습니다".into()));
    }
    let txn = db.begin().await.map_err(internal)?;
    // 먼저 새 관리자를 최상위로 옮겨 순환 관계와 자기 참조가 생기지 않게 한다.
    let result = txn.execute_raw(sql(db,
        "UPDATE users SET parent_id=NULL WHERE id=? AND parent_id=?",
        [id.into(), user.id.into()],
    )).await.map_err(internal)?;
    if result.rows_affected() != 1 {
        return Err((Status::Conflict, "현재 가족 구성원에게만 이전할 수 있습니다".into()));
    }
    txn.execute_raw(sql(db, "UPDATE users SET parent_id=? WHERE id=? OR parent_id=?",
        [id.into(), user.id.into(), user.id.into()])).await.map_err(internal)?;
    txn.execute_raw(sql(db, "DELETE FROM family_invitations WHERE parent_id=?", [user.id.into()]))
        .await.map_err(internal)?;
    txn.commit().await.map_err(internal)?;
    Ok(Status::NoContent)
}

pub fn routes() -> Vec<Route> {
    routes![
        google, google_callback, session, logout, invite, accept, cancel_invitation, leave, remove_member, transfer,
        mcp_token_status, issue_mcp_token, revoke_mcp_token,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rocket::local::asynchronous::Client;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn oauth_exchanges_code_and_requires_verified_google_email() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let google = Google {
            token_url: format!("{base}/token"),
            userinfo_url: format!("{base}/userinfo"),
            ..Google::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.db");
        let db = crate::db::connect(&path).await.unwrap().conn;
        let (figment, mut cfg) = crate::load_config(Some(path.clone())).unwrap();
        cfg.google_client_id = "fixture-id".into();
        cfg.google_client_secret = "fixture-secret".into();
        cfg.public_url = "http://localhost:8000".into();
        let app = rocket::custom(figment)
            .manage(cfg)
            .manage(google)
            .manage(db)
            .mount("/api", routes());
        let client = Client::tracked(app).await.unwrap();
        for (verified, mcp) in [(false, false), (true, false), (true, true)] {
            let pending = Cookie::new(crate::mcp_oauth::PENDING_COOKIE, "test-pending");
            let start = if mcp {
                client.get("/api/auth/google?mcp=true").cookie(pending.clone())
            } else {
                client.get("/api/auth/google")
            }.dispatch().await;
            let url = reqwest::Url::parse(start.headers().get_one("Location").unwrap()).unwrap();
            let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
            let callback = format!("/api/auth/google/callback?state={}&code=fixture-code", params["state"]);
            let exchange = async {
                for endpoint in ["token", "userinfo"] {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = BufReader::new(&mut stream);
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        assert!(request.read_line(&mut line).await.unwrap() > 0);
                        if line == "\r\n" {
                            break;
                        }
                        headers.push_str(&line);
                    }
                    let body = if endpoint == "token" {
                        assert!(headers.starts_with("POST /token "));
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                line.to_lowercase()
                                    .strip_prefix("content-length: ")?
                                    .parse::<usize>()
                                    .ok()
                            })
                            .unwrap();
                        let mut bytes = vec![0; length];
                        request.read_exact(&mut bytes).await.unwrap();
                        let fields: std::collections::HashMap<_, _> = String::from_utf8(bytes)
                            .unwrap()
                            .split('&')
                            .map(|s| {
                                let (k, v) = s.split_once('=').unwrap();
                                (k.to_owned(), v.to_owned())
                            })
                            .collect();
                        assert_eq!(fields["code"], "fixture-code");
                        assert_eq!(fields["client_secret"], "fixture-secret");
                        assert_eq!(hash(&fields["code_verifier"]), params["code_challenge"]);
                        json!({"access_token":"fixture-access"})
                    } else {
                        assert!(headers.starts_with("GET /userinfo "));
                        assert!(headers.to_lowercase().contains("authorization: bearer fixture-access"));
                        json!({"sub":"google-123","email":"me@example.com","email_verified":verified})
                    }
                    .to_string();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).await.unwrap();
                }
            };
            let request = if mcp {
                client.get(callback.clone()).cookie(pending)
            } else {
                client.get(callback.clone())
            };
            let (res, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                tokio::join!(request.dispatch(), exchange)
            })
            .await
            .unwrap();
            if verified {
                assert_eq!(res.status(), Status::SeeOther);
                assert_eq!(res.headers().get_one("Location"), Some(if mcp { "/oauth/consent" } else { "/" }));
                assert_eq!(res.cookies().get(SESSION).unwrap().http_only(), Some(true));
                let session: Value = client
                    .get("/api/auth/session")
                    .dispatch()
                    .await
                    .into_json()
                    .await
                    .unwrap();
                assert_eq!(session["user"]["email"], "me@example.com");
            } else {
                assert_eq!(res.status(), Status::Unauthorized);
                assert!(res.cookies().get(SESSION).is_none());
            }
            assert_eq!(client.get(callback).dispatch().await.status(), Status::BadRequest);
        }
    }
}
