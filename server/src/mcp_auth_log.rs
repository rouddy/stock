//! HTTP MCP 인증 결과를 요청당 한 줄로 기록한다.

use std::convert::Infallible;
use std::io::Write;
use std::sync::OnceLock;

use reqwest::Url;
use rocket::Request;
use rocket::http::Status;
use rocket::request::{FromRequest, Outcome};
use serde_json::{Value, json};

#[derive(Default)]
pub(crate) struct AuthLog {
    client: OnceLock<String>,
    grant: OnceLock<String>,
    callback: OnceLock<&'static str>,
    pub grant_type: OnceLock<&'static str>,
    pub oauth_error: OnceLock<&'static str>,
    pub access_expires: OnceLock<i64>,
    pub refresh_expires: OnceLock<i64>,
    reason: OnceLock<&'static str>,
}

impl AuthLog {
    pub fn for_request<'r>(req: &'r Request<'_>) -> &'r Self {
        req.local_cache(Self::default)
    }

    pub fn client(&self, id: &str) {
        self.client
            .get_or_init(|| crate::auth::hash(id)[..12].to_owned());
    }

    pub fn grant(&self, grant_id: &str) {
        self.grant
            .get_or_init(|| crate::auth::hash(grant_id)[..12].to_owned());
    }

    pub fn callback(&self, uri: &str) {
        self.callback.get_or_init(|| callback_kind(uri));
    }

    pub fn registered_callbacks(&self, uris: &[String]) {
        if let Some((first, rest)) = uris.split_first() {
            let kind = callback_kind(first);
            self.callback.get_or_init(|| {
                if rest.iter().all(|uri| callback_kind(uri) == kind) {
                    kind
                } else {
                    "mixed"
                }
            });
        }
    }

    pub fn reason(&self, reason: &'static str) {
        self.reason.get_or_init(|| reason);
    }
}

fn callback_kind(uri: &str) -> &'static str {
    let url = Url::parse(uri).ok();
    match url.as_ref().and_then(Url::host_str) {
        Some("chatgpt.com") => "chatgpt",
        Some(
            "oauth-redirect.googleusercontent.com"
            | "oauth-redirect-sandbox.googleusercontent.com"
            | "oauth-redirect-test.googleusercontent.com",
        ) => "google",
        Some("localhost" | "127.0.0.1" | "[::1]") => "loopback",
        _ => "other",
    }
}

#[rocket::async_trait]
impl<'r> FromRequest<'r> for &'r AuthLog {
    type Error = Infallible;

    async fn from_request(req: &'r Request<'_>) -> Outcome<Self, Self::Error> {
        Outcome::Success(AuthLog::for_request(req))
    }
}

fn user_agent_kind(value: &str) -> &'static str {
    for product in value.split([' ', '/', '(', ')', ';']) {
        if product.eq_ignore_ascii_case("Google") {
            return "google";
        }
        if product.eq_ignore_ascii_case("ChatGPT") || product.eq_ignore_ascii_case("ChatGPT-User") {
            return "chatgpt";
        }
        if product.eq_ignore_ascii_case("Codex") || product.eq_ignore_ascii_case("codex-cli") {
            return "codex";
        }
    }
    "other"
}

pub(crate) fn event(req: &Request<'_>, status: Status) -> Option<Value> {
    let path = req.uri().path().as_str().trim_end_matches('/');
    match path {
        "/mcp" if status.code >= 400 && status != Status::MethodNotAllowed => {}
        "/oauth/register" | "/oauth/authorize" | "/oauth/consent" | "/oauth/token"
        | "/oauth/revoke" => {}
        _ => return None,
    }
    let log = AuthLog::for_request(req);
    if path == "/mcp" && log.reason.get().is_none() {
        return None;
    }
    let mut event = json!({
        "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "path": path, "method": req.method().as_str(), "status": status.code,
        "user_agent_kind": req.headers().get_one("User-Agent").map(user_agent_kind),
        "client_ref": log.client.get(), "grant_ref": log.grant.get(),
        "callback_kind": log.callback.get(), "grant_type": log.grant_type.get(),
        "oauth_error": log.oauth_error.get(), "reason": log.reason.get(),
        "access_expires_at": log.access_expires.get(), "refresh_expires_at": log.refresh_expires.get(),
    });
    event.as_object_mut()?.retain(|_, value| !value.is_null());
    Some(event)
}

pub(crate) fn write(req: &Request<'_>, status: Status) {
    if let Some(event) = event(req, status) {
        let line = format!("[mcp-auth] {event}\n");
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
}
