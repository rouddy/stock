//! 임시 원장과 서로 다른 로그인 세션으로 실제 HTTP 진입점을 검증한다.
use super::{
    tests::{login, test_client},
    *,
};
use rocket::http::{Cookie, Header};
use rocket::local::asynchronous::Client;
use serde_json::{Value, json};

type Session = Cookie<'static>;

async fn post(client: &Client, who: &Session, url: &str, body: Value, view: &str) -> (Status, Value) {
    let response = client
        .post(url)
        .cookie(who.clone())
        .header(ContentType::JSON)
        .header(Header::new("X-Portfolio-View", view.to_owned()))
        .body(body.to_string())
        .dispatch()
        .await;
    let status = response.status();
    let text = response.into_string().await.unwrap_or_default();
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn save(client: &Client, who: &Session, url: &str, body: Value, view: &str) {
    let (status, value) = post(client, who, url, body, view).await;
    assert_eq!(status, Status::Ok, "{value}");
}

async fn dashboard(client: &Client, who: &Session, view: &str) -> Value {
    let (status, value) = post(client,who,"/api/graphql",json!({"query":
        "{ summary { totalValue holdingCount } accounts { id accountNumber portfolioOwner value } holdings { id stockId owner accountId fxRate } stocks { id name targetWeight sector assetClass valueKrw } strategy { assetClasses { code } sectors { name } } }"}),view).await;
    assert_eq!(status, Status::Ok, "{value}");
    assert!(value.get("errors").is_none(), "{value}");
    value["data"].clone()
}

#[tokio::test]
async fn accepted_family_shares_balances_and_keeps_strategies_independent() {
    let (client, _dir, parent) = test_client(false).await;
    check_family(client, parent).await;
}

#[tokio::test]
#[ignore = "requires STOCK_TEST_MYSQL_URL pointing at a fresh, disposable MySQL database"]
async fn mysql_family_and_tokens() {
    let target = crate::db::DatabaseTarget::try_from(std::env::var("STOCK_TEST_MYSQL_URL").unwrap()).unwrap();
    assert!(matches!(target, crate::db::DatabaseTarget::Mysql(_)));
    let dir = tempfile::tempdir().unwrap();
    let (client, owner) = super::tests::client_for(target.clone(), dir.path(), false).await;
    super::tests::check_integration_settings(&client, &owner).await;
    check_family(client, owner).await;
    // Reconnect to verify migration replay and persistent member routing.
    let (client, owner) = super::tests::client_for(target, dir.path(), false).await;
    super::tests::check_token_lifecycle(&client, owner.clone()).await;
    super::mcp_oauth_tests::check_oauth(&client, owner).await;
}

async fn check_family(client: Client, parent: Session) {
    let child = login(&client, "child", "child@example.com").await;
    let stranger = login(&client, "other", "other@example.com").await;
    let classes = &dashboard(&client, &child, "combined").await["strategy"]["assetClasses"];
    assert_eq!(classes, &json!([{"code":"equity"},{"code":"cash"},{"code":"bond"}]));

    for (session, rate, target) in [(&parent, 1200, 60), (&child, 1500, 30)] {
        save(
            &client,
            session,
            "/api/accounts",
            json!({"accounts":[{"company":"증권사","account_number":"123","account_type":"isa"}]}),
            "combined",
        )
        .await;
        save(
            &client,
            session,
            "/api/market-data",
            json!({"fx_rates":{"USD":rate}}),
            "combined",
        )
        .await;
        save(
            &client,
            session,
            "/api/stocks",
            json!({"stocks":[{"symbol":"AAA","name":"공통 종목","asset_class":"equity","target_weight":target}]}),
            "combined",
        )
        .await;
        save(
            &client,
            session,
            "/api/holdings",
            json!({"holdings":[{"stock_id":1,"account_id":1,"currency":"USD","market_value":10}]}),
            "combined",
        )
        .await;
    }
    save(
        &client,
        &child,
        "/api/allocation/asset-classes",
        json!({"upsert":[{"code":"metal","name":"금속","target_weight":10}],"delete":[]}),
        "combined",
    )
    .await;
    save(&client,&child,"/api/holdings",json!({"holdings":[{"name":"자녀 종목","symbol":"BBB","asset_class":"metal","currency":"KRW","market_value":125}]}),"combined").await;
    for (session, name) in [(&parent, "통합 기술"), (&child, "개인 기술")] {
        save(
            &client,
            session,
            "/api/allocation/sectors",
            json!({"upsert":[{"name":name,"target_weight":100}],"delete_ids":[]}),
            "combined",
        )
        .await;
    }
    save(
        &client,
        &child,
        "/api/allocation/stocks",
        json!({"stocks":[{"id":1,"asset_class":"equity","sector":"개인 기술","sector_change_reason":"초기 분류"}]}),
        "combined",
    )
    .await;
    assert_eq!(
        post(
            &client,
            &parent,
            "/api/family/invitations",
            json!({"email":"CHILD@example.com"}),
            "combined"
        )
        .await
        .0,
        Status::Created
    );
    let session: Value = client
        .get("/api/auth/session")
        .cookie(child.clone())
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    let id = session["invitations"][0]["id"].as_i64().unwrap();
    let url = format!("/api/family/invitations/{id}/accept");
    assert_eq!(
        post(&client, &stranger, &url, json!({}), "combined").await.0,
        Status::Conflict
    );
    assert_eq!(
        dashboard(&client, &parent, "combined").await["summary"]["totalValue"],
        12000.0
    );
    assert_eq!(
        post(&client, &child, &url, json!({}), "combined").await.0,
        Status::NoContent
    );
    assert_eq!(
        post(&client, &child, &url, json!({}), "personal").await.0,
        Status::Conflict
    );

    let family = dashboard(&client, &parent, "combined").await;
    assert_eq!(family, dashboard(&client, &child, "combined").await);
    assert_eq!(family["summary"]["totalValue"], 27125.0);
    assert_eq!(family["accounts"].as_array().unwrap().len(), 2);
    assert_ne!(family["accounts"][0]["id"], family["accounts"][1]["id"]);
    assert_eq!(family["accounts"][0]["portfolioOwner"], "child@example.com");
    assert_eq!(family["accounts"][1]["portfolioOwner"], "owner@example.com");
    assert_eq!(family["stocks"][0]["valueKrw"], 27000.0);
    assert_eq!(family["stocks"][0]["targetWeight"], 60.0);
    assert_eq!(family["stocks"][1]["assetClass"], ":unassigned");
    let id = family["stocks"][1]["id"].as_i64().unwrap();
    assert!(id < 0);

    let allocation = json!({"stocks":[{"id":id,"asset_class":"equity","sector":"통합 기술","target_weight":18,"sector_change_reason":"가족 전략 편입"}]});
    assert_eq!(
        post(
            &client,
            &child,
            "/api/allocation/stocks",
            allocation.clone(),
            "combined"
        )
        .await
        .0,
        Status::Forbidden
    );
    assert_eq!(
        post(
            &client,
            &stranger,
            "/api/allocation/stocks",
            allocation.clone(),
            "combined"
        )
        .await
        .0,
        Status::BadRequest
    );
    save(&client, &parent, "/api/allocation/stocks", allocation, "combined").await;
    let combined = dashboard(&client, &child, "combined").await;
    assert_eq!(combined["stocks"][1]["targetWeight"], 18.0);
    assert_eq!(combined["stocks"][1]["sector"], "통합 기술");
    let private = dashboard(&client, &child, "personal").await;
    assert_eq!(private["summary"]["totalValue"], 15125.0);
    assert_eq!(private["stocks"][0]["targetWeight"], 30.0);
    assert_eq!(private["stocks"][0]["sector"], "개인 기술");
    assert_eq!(private["stocks"][1]["assetClass"], "metal");
    assert!(private["stocks"][1]["targetWeight"].is_null());
    assert_eq!(
        dashboard(&client, &stranger, "combined").await["summary"]["holdingCount"],
        0
    );
    assert_eq!(
        post(
            &client,
            &parent,
            "/api/graphql",
            json!({"query":"{stocks{id}}"}),
            "personal"
        )
        .await
        .0,
        Status::Forbidden
    );
    let again = login(&client, "child", "child@example.com").await;
    assert_eq!(private, dashboard(&client, &again, "personal").await);
}

#[tokio::test]
async fn login_state_logout_and_anonymous_access() {
    let (client, _dir, session) = test_client(false).await;
    for url in ["/api/graphql?query=%7Bstocks%7Bid%7D%7D", "/api/integrations/kb"] {
        assert_eq!(client.get(url).dispatch().await.status(), Status::Unauthorized);
    }
    assert_eq!(
        client
            .post("/api/accounts")
            .header(ContentType::JSON)
            .body("{}")
            .dispatch()
            .await
            .status(),
        Status::Unauthorized
    );
    assert_eq!(client.post("/mcp").dispatch().await.status(), Status::Unauthorized);
    let start = client.get("/api/auth/google").dispatch().await;
    let redirect = reqwest::Url::parse(start.headers().get_one("Location").unwrap()).unwrap();
    let params: std::collections::HashMap<_, _> = redirect.query_pairs().collect();
    assert_eq!(redirect.host_str(), Some("accounts.google.com"));
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["redirect_uri"], "http://localhost:8000/api/auth/google/callback");
    assert_eq!(
        client
            .get("/api/auth/google/callback?state=wrong&error=access_denied")
            .dispatch()
            .await
            .status(),
        Status::BadRequest
    );
    assert_eq!(
        client
            .get(format!(
                "/api/auth/google/callback?state={}&error=access_denied",
                params["state"]
            ))
            .dispatch()
            .await
            .status(),
        Status::SeeOther
    );
    assert_eq!(
        client
            .post("/api/auth/logout")
            .cookie(session.clone())
            .dispatch()
            .await
            .status(),
        Status::NoContent
    );
    assert_eq!(
        client
            .get("/api/integrations/kb")
            .cookie(session)
            .dispatch()
            .await
            .status(),
        Status::Unauthorized
    );
}
