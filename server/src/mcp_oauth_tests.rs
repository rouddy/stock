use crate::{auth, mcp_oauth::PENDING_COOKIE};
use reqwest::Url;
use rocket::http::{ContentType, Cookie, Header, Status};
use rocket::local::asynchronous::{Client, LocalResponse};
use serde_json::{Value, json};

const ISSUER: &str = "http://localhost:8000";
const RESOURCE: &str = "http://localhost:8000/mcp";
const REDIRECT: &str = "https://chatgpt.com/connector_platform_oauth_redirect";
const VERIFIER: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

fn form(fields: &[(&str, &str)]) -> String {
    let mut url = Url::parse(ISSUER).unwrap();
    url.query_pairs_mut().extend_pairs(fields.iter().copied());
    url.query().unwrap().to_owned()
}

async fn post<'a>(client: &'a Client, path: &'a str, fields: &[(&str, &str)]) -> LocalResponse<'a> {
    client
        .post(path)
        .header(ContentType::Form)
        .body(form(fields))
        .dispatch()
        .await
}

async fn rpc<'a>(
    client: &'a Client,
    token: Option<&str>,
    method: &str,
    params: Value,
) -> LocalResponse<'a> {
    let mut request = client
        .post("/mcp")
        .header(ContentType::JSON)
        .header(Header::new("Accept", "application/json, text/event-stream"));
    if let Some(token) = token {
        request = request.header(Header::new("Authorization", format!("bearer {token}")));
    }
    request
        .body(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string())
        .dispatch()
        .await
}

async fn authorize_code(client: &Client, member: &Cookie<'static>, id: &str, approve: bool) -> Url {
    let query = form(&[
        ("response_type", "code"),
        ("client_id", id),
        ("redirect_uri", REDIRECT),
        ("code_challenge", &auth::hash(VERIFIER)),
        ("code_challenge_method", "S256"),
        ("resource", RESOURCE),
        ("scope", "portfolio"),
        ("state", "test&state"),
    ]);
    let response = client
        .get(format!("/oauth/authorize?{query}"))
        .dispatch()
        .await;
    assert_eq!(response.status(), Status::SeeOther);
    assert_eq!(
        response.headers().get_one("Location"),
        Some("/oauth/consent")
    );
    let csrf = response
        .cookies()
        .get(PENDING_COOKIE)
        .unwrap()
        .value()
        .to_owned();
    assert_eq!(
        response.headers().get_one("Referrer-Policy"),
        Some("no-referrer")
    );
    let sign_in = client.get("/oauth/consent").dispatch().await;
    assert_eq!(
        sign_in.headers().get_one("Location"),
        Some("/api/auth/google?mcp=true")
    );

    let prompt = client
        .get("/oauth/consent")
        .cookie(member.clone())
        .dispatch()
        .await;
    assert_eq!(prompt.status(), Status::Ok);
    assert!(
        prompt
            .into_string()
            .await
            .unwrap()
            .contains("mcp-member@example.com")
    );
    let invalid_consent = client
        .post("/oauth/consent")
        .cookie(member.clone())
        .header(ContentType::Form)
        .body("csrf=wrong&approve=true")
        .dispatch()
        .await;
    assert_eq!(invalid_consent.status(), Status::Forbidden);
    let approval = client
        .post("/oauth/consent")
        .cookie(member.clone())
        .header(ContentType::Form)
        .body(form(&[
            ("csrf", &csrf),
            ("approve", if approve { "true" } else { "false" }),
        ]))
        .dispatch()
        .await;
    assert_eq!(approval.status(), Status::SeeOther);
    let redirect = Url::parse(approval.headers().get_one("Location").unwrap()).unwrap();
    let params: std::collections::HashMap<_, _> = redirect.query_pairs().collect();
    assert_eq!(params["state"], "test&state");
    assert_eq!(params["iss"], ISSUER);
    redirect
}

#[tokio::test]
async fn chatgpt_oauth_flow_and_account_isolation() {
    let (client, _dir, owner) = super::tests::test_client(false).await;
    check_oauth(&client, owner).await;
}

pub(super) async fn check_oauth(client: &Client, owner: Cookie<'static>) {
    let response = rpc(client, None, "tools/list", json!({})).await;
    assert_eq!(response.status(), Status::Unauthorized);
    assert_eq!(
        response.headers().get_one("WWW-Authenticate"),
        Some(
            "Bearer resource_metadata=\"http://localhost:8000/.well-known/oauth-protected-resource/mcp\", scope=\"portfolio\"",
        )
    );
    let metadata: Value = client
        .get("/.well-known/oauth-protected-resource/mcp")
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    assert_eq!(metadata["resource"], RESOURCE);
    assert_eq!(metadata["authorization_servers"], json!([ISSUER]));
    let discovery: Value = client
        .get("/.well-known/oauth-authorization-server")
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    assert_eq!(
        discovery["code_challenge_methods_supported"],
        json!(["S256"])
    );
    assert_eq!(
        discovery["token_endpoint_auth_methods_supported"],
        json!(["none"])
    );

    let register =
        |uri: &str| {
            client.post("/oauth/register").header(ContentType::JSON).body(json!({
        "redirect_uris": [uri], "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"], "response_types": ["code"],
        "client_name": "ChatGPT"
    }).to_string())
        };
    assert_eq!(
        register("https://chatgpt.com.example.org/connector_platform_oauth_redirect")
            .dispatch()
            .await
            .status(),
        Status::BadRequest
    );
    let response = register(REDIRECT).dispatch().await;
    assert_eq!(response.status(), Status::Created);
    let details: Value = response.into_json().await.unwrap();
    let id = details["client_id"].as_str().unwrap();
    assert_eq!(
        client
            .get(format!(
                "/oauth/authorize?{}",
                form(&[
                    ("client_id", id),
                    ("redirect_uri", "https://chatgpt.com/connector/oauth/other"),
                    ("response_type", "code"),
                    ("code_challenge", &auth::hash(VERIFIER)),
                    ("code_challenge_method", "S256"),
                    ("resource", RESOURCE),
                ])
            ))
            .dispatch()
            .await
            .status(),
        Status::BadRequest
    );
    assert_eq!(
        post(client, "/oauth/token", &[]).await.status(),
        Status::BadRequest
    );

    let member = super::tests::login(client, "mcp-member", "mcp-member@example.com").await;
    let denied = authorize_code(client, &member, id, false).await;
    assert!(
        denied
            .query_pairs()
            .any(|(k, v)| k == "error" && v == "access_denied")
    );
    let approved = authorize_code(client, &member, id, true).await;
    let params: std::collections::HashMap<_, _> = approved.query_pairs().collect();
    let grant = |resource, verifier| {
        [
            ("grant_type", "authorization_code"),
            ("client_id", id),
            ("redirect_uri", REDIRECT),
            ("code", params["code"].as_ref()),
            ("code_verifier", verifier),
            ("resource", resource),
        ]
    };
    for (resource, verifier, error) in [
        ("https://other.example/mcp", VERIFIER, "invalid_target"),
        (
            RESOURCE,
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "invalid_grant",
        ),
    ] {
        let response = post(client, "/oauth/token", &grant(resource, verifier)).await;
        assert_eq!(response.status(), Status::BadRequest);
        assert_eq!(response.into_json::<Value>().await.unwrap()["error"], error);
    }
    let response = post(client, "/oauth/token", &grant(RESOURCE, VERIFIER)).await;
    assert_eq!(response.status(), Status::Ok);
    assert_eq!(
        response.headers().get_one("Cache-Control"),
        Some("no-store")
    );
    assert_eq!(response.headers().get_one("Pragma"), Some("no-cache"));
    let tokens: Value = response.into_json().await.unwrap();
    let access = tokens["access_token"].as_str().unwrap();
    let refresh = tokens["refresh_token"].as_str().unwrap();

    let initialized = rpc(client, Some(access), "initialize", json!({
        "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}
    })).await;
    assert_eq!(initialized.status(), Status::Ok);
    let tools: Value = rpc(client, Some(access), "tools/list", json!({}))
        .await
        .into_json()
        .await
        .unwrap();
    let tools = tools["result"]["tools"].as_array().unwrap();
    assert!(!tools.is_empty());
    assert!(tools.iter().all(
        |tool| tool["securitySchemes"] == json!([{"type": "oauth2", "scopes": ["portfolio"]}])
    ));
    assert_eq!(
        rpc(client, Some(refresh), "tools/list", json!({}))
            .await
            .status(),
        Status::Unauthorized
    );

    let title = "OAuth 개인 원장";
    let updated: Value = rpc(
        client,
        Some(access),
        "tools/call",
        json!({
            "name": "update_settings", "arguments": {"title": title}
        }),
    )
    .await
    .into_json()
    .await
    .unwrap();
    assert_eq!(updated["result"]["isError"], false);
    let owner_token: Value = client
        .post("/api/auth/mcp-token")
        .cookie(owner)
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    for (token, can_see_title) in [(Some(access), true), (owner_token["token"].as_str(), false)] {
        let strategy = rpc(
            client,
            token,
            "tools/call",
            json!({"name": "get_strategy", "arguments": {}}),
        )
        .await
        .into_string()
        .await
        .unwrap();
        assert_eq!(strategy.contains(title), can_see_title);
    }
    let refresh_fields = [
        ("grant_type", "refresh_token"),
        ("client_id", id),
        ("refresh_token", refresh),
        ("resource", RESOURCE),
    ];
    let rotated = post(client, "/oauth/token", &refresh_fields).await;
    assert_eq!(rotated.status(), Status::Ok);
    let rotated: Value = rotated.into_json().await.unwrap();
    let rotated_access = rotated["access_token"].as_str().unwrap();
    assert_ne!(rotated_access, access);
    assert_eq!(
        rpc(client, Some(access), "tools/list", json!({}))
            .await
            .status(),
        Status::Unauthorized
    );
    assert_eq!(
        rpc(client, Some(rotated_access), "tools/list", json!({}))
            .await
            .status(),
        Status::Ok
    );
    assert_eq!(
        post(client, "/oauth/token", &refresh_fields).await.status(),
        Status::BadRequest
    );
    assert_eq!(
        rpc(client, Some(rotated_access), "tools/list", json!({}))
            .await
            .status(),
        Status::Unauthorized
    );

    for replay in [true, false] {
        let approved = authorize_code(client, &member, id, true).await;
        let code = approved
            .query_pairs()
            .find(|(key, _)| key == "code")
            .unwrap()
            .1;
        let grant = [
            ("grant_type", "authorization_code"),
            ("client_id", id),
            ("redirect_uri", REDIRECT),
            ("code", code.as_ref()),
            ("code_verifier", VERIFIER),
            ("resource", RESOURCE),
        ];
        let response = post(client, "/oauth/token", &grant).await;
        assert_eq!(response.status(), Status::Ok);
        let tokens: Value = response.into_json().await.unwrap();
        let access = tokens["access_token"].as_str().unwrap();
        assert_eq!(
            rpc(client, Some(access), "tools/list", json!({}))
                .await
                .status(),
            Status::Ok
        );
        if replay {
            assert_eq!(
                post(client, "/oauth/token", &grant).await.status(),
                Status::BadRequest
            );
        } else {
            let refresh = tokens["refresh_token"].as_str().unwrap();
            assert_eq!(
                post(
                    client,
                    "/oauth/revoke",
                    &[("token", refresh), ("client_id", id)]
                )
                .await
                .status(),
                Status::Ok
            );
        }
        assert_eq!(
            rpc(client, Some(access), "tools/list", json!({}))
                .await
                .status(),
            Status::Unauthorized
        );
    }
}
